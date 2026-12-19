//! Brouillons préparés par un assistant (lot MCP2).
//!
//! Le serveur MCP n'a ni connexion aux serveurs de courrier ni droit
//! d'écriture sur le cache : l'outil `creer_brouillon` dépose la demande dans
//! une petite base à part (`mcp-brouillons.sqlite`, chiffrée par la clé du
//! cache), et l'application, quand elle est ouverte, l'enregistre dans
//! « Brouillons » par le même chemin que la rédaction, après avoir de nouveau
//! vérifié le réglage et le compte. Rien n'est jamais envoyé : l'utilisateur
//! relit le brouillon et l'envoie lui-même.
//!
//! Plafonds : 10 brouillons par heure, 20 en attente, 20 destinataires,
//! 50 000 caractères de texte.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use super::Settings;
use crate::cache::Cache;

/// Fichier de la file, dans le dossier des données.
const FILE: &str = "mcp-brouillons.sqlite";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS drafts (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    account TEXT    NOT NULL,
    request TEXT    NOT NULL,
    created INTEGER NOT NULL,
    -- pending, done, refused, failed
    state   TEXT    NOT NULL DEFAULT 'pending',
    detail  TEXT    NOT NULL DEFAULT '',
    done    INTEGER
);
";

/// Brouillons demandés par heure, au plus.
const PER_HOUR: i64 = 10;
/// Demandes en attente (application fermée), au plus.
const MAX_PENDING: i64 = 20;
const MAX_RECIPIENTS: usize = 20;
const MAX_SUBJECT_CHARS: usize = 300;
const MAX_TEXT_CHARS: usize = 50_000;
/// Demandes traitées gardées (plafond horaire, résultat rendu au serveur).
const KEPT_SECONDS: i64 = 24 * 3600;

/// Attente du résultat par l'outil, avant de répondre « en attente ».
#[cfg(not(test))]
const WAIT_FOR_APP: Duration = Duration::from_secs(8);
#[cfg(test)]
const WAIT_FOR_APP: Duration = Duration::from_millis(300);
const WAIT_STEP: Duration = Duration::from_millis(250);
/// Intervalle de lecture de la file par l'application.
const POLL: Duration = Duration::from_secs(2);

/// Brouillon demandé, tel que déposé dans la file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Request {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub text: String,
    /// Réponse à un message : son dossier et son UID.
    pub reply_to: Option<(String, u32)>,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// File des brouillons demandés.
pub(crate) struct Queue {
    conn: Connection,
}

impl std::fmt::Debug for Queue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Queue").finish_non_exhaustive()
    }
}

impl Queue {
    /// Ouvre (crée) la file à côté du cache `cache_path`, chiffrée comme lui.
    pub(crate) fn open(cache_path: &Path) -> Result<Self, String> {
        let key = crate::cache::existing_key(cache_path)?;
        let conn = crate::cache::open_annex(&file_beside(cache_path), key.as_ref())?;
        Self::with(conn)
    }

    fn with(conn: Connection) -> Result<Self, String> {
        conn.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
        Ok(Self { conn })
    }

    /// Demandes de la dernière heure, et demandes en attente.
    fn counts(&self, now: i64) -> Result<(i64, i64), String> {
        self.conn
            .query_row("SELECT COALESCE(SUM(created > ?1), 0), COALESCE(SUM(state = 'pending'), 0) FROM drafts", params![now - 3600], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(|e| e.to_string())
    }

    fn push(&self, account: &str, request: &Request, now: i64) -> Result<i64, String> {
        let text = serde_json::to_string(request).map_err(|e| e.to_string())?;
        self.conn
            .execute("INSERT INTO drafts (account, request, created) VALUES (?1, ?2, ?3)", params![account, text, now])
            .map_err(|e| e.to_string())?;
        Ok(self.conn.last_insert_rowid())
    }

    /// État d'une demande, et son détail.
    fn state(&self, id: i64) -> Result<Option<(String, String)>, String> {
        self.conn
            .query_row("SELECT state, detail FROM drafts WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(|e| e.to_string())
    }

    fn pending(&self) -> Result<Vec<(i64, String, String)>, String> {
        let mut stmt =
            self.conn.prepare("SELECT id, account, request FROM drafts WHERE state = 'pending' ORDER BY id").map_err(|e| e.to_string())?;
        let rows = stmt.query_map(params![], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }

    /// Termine une demande (le texte du brouillon est effacé) et retire les
    /// demandes traitées depuis plus d'un jour.
    fn finish(&self, id: i64, state: &str, detail: &str, now: i64) -> Result<(), String> {
        self.conn
            .execute("UPDATE drafts SET state = ?2, detail = ?3, done = ?4, request = '' WHERE id = ?1", params![id, state, detail, now])
            .map_err(|e| e.to_string())?;
        self.conn
            .execute("DELETE FROM drafts WHERE state != 'pending' AND created < ?1", params![now - KEPT_SECONDS])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// Fichier de la file, à côté du cache.
fn file_beside(cache_path: &Path) -> PathBuf {
    cache_path.with_file_name(FILE)
}

// ------------------------------------------------------------------ demande (serveur MCP)

/// Adresse plausible : une partie locale, un domaine, sans espace ni
/// caractère de contrôle (`Nom <adresse>` accepté).
fn valid_address(text: &str) -> bool {
    let (_, email) = mail_core::mime::parse_address(text);
    let Some((local, domain)) = email.rsplit_once('@') else { return false };
    !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && email.len() <= 254
        && !email.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | ',' | ';'))
}

/// Liste d'adresses d'un argument (texte seul ou liste de textes).
fn addresses(arguments: &Value, key: &str) -> Result<Vec<String>, String> {
    let list: Vec<String> = match arguments.get(key) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(s)) => mail_core::compose::parse_address_list(s),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| v.as_str().map(|s| s.trim().to_owned()).ok_or_else(|| format!("« {key} » : une liste d'adresses est attendue.")))
            .collect::<Result<_, _>>()?,
        Some(_) => return Err(format!("« {key} » : une liste d'adresses est attendue.")),
    };
    let list: Vec<String> = list.into_iter().filter(|a| !a.is_empty()).collect();
    // Le texte entier, nom compris : un retour à la ligne ajouterait un en-tête.
    if let Some(bad) = list.iter().find(|a| a.chars().any(char::is_control) || !valid_address(a)) {
        return Err(format!("Adresse invalide dans « {key} » : {}", bad.escape_debug()));
    }
    // Seule l'adresse est gardée, sans le nom affiché.
    Ok(list.iter().map(|a| mail_core::mime::parse_address(a).1).collect())
}

/// Demande de brouillon lue dans les arguments de l'outil.
fn request(arguments: &Value) -> Result<Request, String> {
    let text_of = |key: &str| -> Result<String, String> {
        match arguments.get(key) {
            None | Some(Value::Null) => Ok(String::new()),
            Some(Value::String(s)) => Ok(s.clone()),
            Some(_) => Err(format!("« {key} » doit être un texte.")),
        }
    };
    let reply_to = match arguments.get("en_reponse_a") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let folder = v.get("dossier").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
            let uid = v.get("uid").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0);
            match (folder, uid) {
                (Some(folder), Some(uid)) => Some((folder.trim().to_owned(), uid)),
                _ => return Err("« en_reponse_a » demande « dossier » et « uid » (voir chercher_messages).".into()),
            }
        }
    };
    let request = Request {
        to: addresses(arguments, "a")?,
        cc: addresses(arguments, "cc")?,
        subject: text_of("objet")?.trim().to_owned(),
        text: text_of("texte")?,
        reply_to,
    };
    if request.to.is_empty() && request.cc.is_empty() && request.reply_to.is_none() {
        return Err("Indiquez au moins un destinataire (« a »), ou le message auquel répondre (« en_reponse_a »).".into());
    }
    if request.to.len() + request.cc.len() > MAX_RECIPIENTS {
        return Err(format!("{MAX_RECIPIENTS} destinataires au plus par brouillon."));
    }
    if request.subject.chars().count() > MAX_SUBJECT_CHARS {
        return Err(format!("Objet trop long : {MAX_SUBJECT_CHARS} caractères au plus."));
    }
    if request.text.trim().is_empty() {
        return Err("« texte » manque : le corps du brouillon.".into());
    }
    if request.text.chars().count() > MAX_TEXT_CHARS {
        return Err(format!("Texte trop long : {MAX_TEXT_CHARS} caractères au plus."));
    }
    Ok(request)
}

/// Refus quand la création de brouillons n'est pas autorisée.
const REFUSED: &str = "Création de brouillons refusée par l'utilisateur : elle n'est pas autorisée dans Librix Mail. \
Ce n'est pas une erreur de la requête : ne réessayez pas. Proposez plutôt le texte du message à l'utilisateur, \
ou dites-lui qu'il peut autoriser les brouillons dans Librix Mail, rubrique Assistants IA des paramètres.";

/// Outil `creer_brouillon` : dépose la demande, puis attend quelques
/// secondes que l'application l'ait enregistrée.
pub(crate) fn create(cache: &Cache, cache_path: &Path, settings: &Settings, account: &str, arguments: &Value) -> Result<Value, String> {
    if !settings.drafts {
        return Err(REFUSED.into());
    }
    let request = request(arguments)?;
    if let Some((folder, uid)) = &request.reply_to {
        if cache.header(account, folder, *uid)?.is_none() {
            return Err("Message auquel répondre introuvable dans ce dossier (voir chercher_messages).".into());
        }
    }
    let queue = Queue::open(cache_path)?;
    let now = now();
    let (last_hour, pending) = queue.counts(now)?;
    if last_hour >= PER_HOUR {
        return Err(format!("Limite atteinte : {PER_HOUR} brouillons par heure. Ne réessayez pas tout de suite."));
    }
    if pending >= MAX_PENDING {
        return Err("Trop de brouillons attendent que Librix Mail soit ouvert. Ne réessayez pas.".into());
    }
    let id = queue.push(account, &request, now)?;
    let started = std::time::Instant::now();
    while started.elapsed() < WAIT_FOR_APP {
        std::thread::sleep(WAIT_STEP);
        match queue.state(id)? {
            Some((state, _)) if state == "done" => {
                return Ok(json!({
                    "resultat": "Brouillon enregistré dans le dossier Brouillons. Il n'a pas été envoyé : l'utilisateur le relira et l'enverra lui-même depuis Librix Mail.",
                }));
            }
            Some((state, detail)) if state != "pending" => return Err(format!("Brouillon non enregistré : {detail}")),
            _ => {}
        }
    }
    Ok(json!({
        "resultat": "Brouillon transmis à Librix Mail : il sera enregistré dans Brouillons dès que l'application sera ouverte. Il ne sera pas envoyé.",
    }))
}

// ------------------------------------------------------------------ reprise (application)

/// Corps HTML d'un texte : caractères spéciaux échappés, paragraphes et
/// retours à la ligne gardés.
fn text_to_html(text: &str) -> String {
    use std::fmt::Write as _;
    let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let normalized = text.replace("\r\n", "\n");
    let mut html = String::new();
    for paragraph in normalized.split("\n\n").map(|p| p.trim_matches('\n')).filter(|p| !p.trim().is_empty()) {
        let _ = write!(html, "<p>{}</p>", paragraph.lines().map(escape).collect::<Vec<_>>().join("<br>"));
    }
    html
}

/// Signature ajoutée d'office, choisie comme dans la rédaction
/// (`signatureBlock`, `src/settings.ts`) : celle par défaut du compte, si la
/// case « brouillons préparés par un assistant » est cochée (décochée par
/// défaut ; les cases des nouveaux messages et des réponses ne jouent pas).
/// Elle repasse par la liste blanche des messages, comme à son enregistrement.
fn signature_block(cache: &Cache, account: &str) -> String {
    let Some(settings) = cache
        .prefs(&["librix.mail"])
        .ok()
        .and_then(|prefs| prefs.into_iter().next())
        .and_then(|(_, value)| serde_json::from_str::<Value>(&value).ok())
    else {
        return String::new();
    };
    if settings["signatureOnAssistantDrafts"].as_bool() != Some(true) {
        return String::new();
    }
    let text_of = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let set = &settings["signatureSets"][account];
    let (id, html, text) = if set.is_object() {
        let list = set["list"].as_array().map_or_default(Vec::as_slice);
        let default_id = &set["defaultId"];
        let Some(entry) = list.iter().find(|e| &e["id"] == default_id).or_else(|| list.first()) else {
            return String::new();
        };
        (text_of(&entry["id"]), text_of(&entry["html"]), text_of(&entry["text"]))
    } else {
        // Avant le lot T4 : une signature par compte.
        ("s1".to_owned(), text_of(&settings["htmlSignatures"][account]), text_of(&settings["signatures"][account]))
    };
    let content = if html.trim().is_empty() {
        let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
        let lines: Vec<String> = text.trim_end().lines().map(|l| if l.is_empty() { "<br>".to_owned() } else { escape(l) }).collect();
        lines.join("<br>")
    } else {
        crate::sanitize::simplify(html.trim())
    };
    if content.trim().is_empty() {
        return String::new();
    }
    let mark: String = id.chars().filter(char::is_ascii_alphanumeric).collect();
    let mark = if mark.is_empty() { "1".to_owned() } else { mark };
    format!("<p><br></p><div data-signature=\"{mark}\">{content}</div>")
}

/// Brouillon de la rédaction d'après une demande ; une réponse reprend les
/// en-têtes de discussion, l'objet et l'expéditeur du message d'origine.
fn draft_of(cache: &mut Cache, account: &str, request: &Request) -> Result<mail_core::compose::Draft, String> {
    let mut draft = mail_core::compose::Draft {
        to: request.to.clone(),
        cc: request.cc.clone(),
        subject: request.subject.clone(),
        html: text_to_html(&request.text),
        ..mail_core::compose::Draft::default()
    };
    if let Some((folder, uid)) = &request.reply_to {
        let header = cache.header(account, folder, *uid)?.ok_or("message d'origine introuvable")?;
        let id = cache.id_for(crate::cache::ImapRef { account: account.to_owned(), mailbox: folder.clone(), uid: *uid });
        if let Some(original) = cache.message(id)? {
            if !original.message_id.is_empty() {
                let references = format!("{} {}", original.references, original.message_id);
                draft.references = Some(references.trim().to_owned());
                draft.in_reply_to = Some(original.message_id.clone());
            }
            if draft.to.is_empty() {
                draft.to = if original.reply_to.is_empty() { vec![header.from_email.clone()] } else { original.reply_to };
            }
        } else if draft.to.is_empty() {
            draft.to = vec![header.from_email.clone()];
        }
        if draft.subject.is_empty() {
            let subject = header.subject.trim();
            let already = subject.get(..3).is_some_and(|start| start.eq_ignore_ascii_case("re:"));
            draft.subject = if already { subject.to_owned() } else { format!("Re: {subject}") };
        }
    }
    draft.html.push_str(&signature_block(cache, account));
    Ok(draft)
}

/// Lance la reprise des brouillons demandés (une fois, au démarrage).
pub(crate) fn start(app: AppHandle, cache_path: PathBuf) {
    std::thread::spawn(move || {
        let mut queue: Option<Queue> = None;
        loop {
            std::thread::sleep(POLL);
            // File créée par le serveur MCP au premier brouillon demandé.
            if queue.is_none() && file_beside(&cache_path).is_file() {
                match Queue::open(&cache_path) {
                    Ok(opened) => queue = Some(opened),
                    Err(e) => {
                        crate::diag::report(&format_args!("brouillons des assistants : {e}"));
                        return;
                    }
                }
            }
            let Some(queue) = &queue else { continue };
            if let Err(e) = step(&app, queue) {
                crate::diag::report(&format_args!("brouillons des assistants : {e}"));
            }
        }
    });
}

/// Enregistre les brouillons en attente.
fn step(app: &AppHandle, queue: &Queue) -> Result<(), String> {
    let pending = queue.pending()?;
    if pending.is_empty() {
        return Ok(());
    }
    let state = app.try_state::<crate::AppState>().ok_or("état de l'application introuvable")?;
    let cache: Arc<Mutex<Cache>> = Arc::clone(&state.cache);
    let settings = Settings::read(&crate::router::lock_cache(&cache));
    let mut saved = 0;
    for (id, account, text) in pending {
        // Réglage relu ici aussi : coupé entre la demande et sa reprise, rien n'est créé.
        if !(settings.enabled && settings.drafts && settings.accounts.contains(&account)) {
            queue.finish(id, "refused", "la création de brouillons n'est plus autorisée dans Librix Mail", now())?;
            continue;
        }
        let outcome = serde_json::from_str::<Request>(&text)
            .map_err(|e| e.to_string())
            .and_then(|request| draft_of(&mut crate::router::lock_cache(&cache), &account, &request))
            .and_then(|draft| {
                state
                    .router
                    .save_draft(&account, draft, Vec::new(), None, crate::router::PlainReplacement::Refused)
                    .map_err(|e| e.to_string())
            });
        match outcome {
            Ok(_) => {
                queue.finish(id, "done", "", now())?;
                saved += 1;
            }
            Err(e) => {
                crate::diag::report(&format_args!("brouillon d'un assistant non enregistré : {e}"));
                queue.finish(id, "failed", &e, now())?;
            }
        }
    }
    if saved > 0 {
        crate::diag::report(&format_args!("{saved} brouillon(s) préparé(s) par un assistant, enregistré(s) dans Brouillons"));
        crate::windows::drafts_changed(app);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp2_adresses() {
        assert!(valid_address("marie@exemple.fr"));
        assert!(valid_address("Marie Dupont <marie@exemple.fr>"));
        for bad in ["", "marie", "@exemple.fr", "marie@exemple", "marie@.fr", "ma rie@exemple.fr"] {
            assert!(!valid_address(bad), "{bad}");
        }
        assert_eq!(addresses(&json!({ "a": "a@x.fr, b@y.fr" }), "a").unwrap(), vec!["a@x.fr", "b@y.fr"]);
        assert!(addresses(&json!({ "a": ["a@x.fr", "pas une adresse"] }), "a").is_err());
        assert_eq!(addresses(&json!({ "a": ["Marie <marie@x.fr>"] }), "a").unwrap(), vec!["marie@x.fr"], "nom affiché retiré");
        for injected in ["Marie\r\nBcc: espion@y.fr <marie@x.fr>", "Marie\nBcc: espion@y.fr <marie@x.fr>", "marie@x.fr\r\nBcc: espion@y.fr"]
        {
            assert!(addresses(&json!({ "a": [injected] }), "a").is_err(), "en-tête injecté refusé : {injected:?}");
        }
    }

    #[test]
    fn mcp2_demande_verifiee() {
        let ok = request(&json!({ "a": ["a@x.fr"], "objet": " Devis ", "texte": "Bonjour" })).unwrap();
        assert_eq!((ok.subject.as_str(), ok.reply_to), ("Devis", None));
        assert!(request(&json!({ "texte": "Bonjour" })).is_err(), "sans destinataire");
        assert!(request(&json!({ "a": "a@x.fr", "texte": " " })).is_err(), "sans texte");
        let many: Vec<String> = (0..=MAX_RECIPIENTS).map(|i| format!("p{i}@x.fr")).collect();
        assert!(request(&json!({ "a": many, "texte": "x" })).is_err(), "trop de destinataires");
        assert!(request(&json!({ "a": "a@x.fr", "texte": "x".repeat(MAX_TEXT_CHARS + 1) })).is_err());
        let reply = request(&json!({ "en_reponse_a": { "dossier": "INBOX", "uid": 7 }, "texte": "Merci" })).unwrap();
        assert_eq!(reply.reply_to, Some(("INBOX".into(), 7)), "réponse sans destinataire : celui du message d'origine");
        assert!(request(&json!({ "en_reponse_a": { "dossier": "INBOX" }, "texte": "Merci" })).is_err());
    }

    #[test]
    fn mcp2_texte_en_html_echappe() {
        assert_eq!(text_to_html("Bonjour,\n\nLigne 1\nLigne 2"), "<p>Bonjour,</p><p>Ligne 1<br>Ligne 2</p>");
        assert_eq!(text_to_html("<script>a & b</script>"), "<p>&lt;script&gt;a &amp; b&lt;/script&gt;</p>");
    }

    #[test]
    fn mcp2_file_plafonds_et_menage() {
        let queue = Queue::with(Connection::open_in_memory().unwrap()).unwrap();
        let request = Request { to: vec!["a@x.fr".into()], text: "x".into(), ..Request::default() };
        let t = 1_000_000;
        let first = queue.push("a1", &request, t - 4000).unwrap();
        let second = queue.push("a1", &request, t).unwrap();
        assert_eq!(queue.counts(t).unwrap(), (1, 2), "une dans l'heure, deux en attente");
        assert_eq!(queue.pending().unwrap().len(), 2);
        queue.finish(second, "done", "", t).unwrap();
        assert_eq!(queue.state(second).unwrap(), Some(("done".into(), String::new())));
        assert_eq!(queue.counts(t).unwrap(), (1, 1), "traitée : comptée dans l'heure, plus en attente");
        let left: String = queue.conn.query_row("SELECT request FROM drafts WHERE id = ?1", params![second], |r| r.get(0)).unwrap();
        assert!(left.is_empty(), "texte effacé une fois traité");
        queue.finish(first, "refused", "coupé", t + KEPT_SECONDS + 1).unwrap();
        assert_eq!(queue.state(first).unwrap(), None, "traitée depuis plus d'un jour : retirée");
    }

    #[test]
    fn mcp2_reponse_reprend_l_origine() {
        use crate::cache::{BodyExtra, Header};
        let mut cache = Cache::in_memory().unwrap();
        let header = Header {
            uid: 7,
            from_name: "Martin".into(),
            from_email: "martin@exemple.fr".into(),
            subject: "Devis".into(),
            preview: String::new(),
            date: 1,
            flags: mail_core::Flags::default(),
            has_attachments: false,
            thread: None,
        };
        cache.upsert_headers("a1", "INBOX", &[header]).unwrap();
        let extra = BodyExtra {
            message_id: "<m7@exemple.fr>".into(),
            references: "<m6@exemple.fr>".into(),
            signature: crate::cache::UNSIGNED.into(),
            ..BodyExtra::default()
        };
        cache.save_body("a1", "INBOX", 7, "moi@exemple.fr", "<p>?</p>", &extra).unwrap();
        let request = Request { text: "Merci".into(), reply_to: Some(("INBOX".into(), 7)), ..Request::default() };
        let draft = draft_of(&mut cache, "a1", &request).unwrap();
        assert_eq!(draft.to, vec!["martin@exemple.fr"]);
        assert_eq!(draft.subject, "Re: Devis");
        assert_eq!(draft.in_reply_to.as_deref(), Some("<m7@exemple.fr>"));
        assert_eq!(draft.references.as_deref(), Some("<m6@exemple.fr> <m7@exemple.fr>"));
        assert!(!draft.html.contains("data-signature"), "aucune signature enregistrée");
    }

    #[test]
    fn mcp2_signature_du_compte() {
        let mut cache = Cache::in_memory().unwrap();
        let settings = json!({
            "signatureOnNew": false,
            "signatureOnReplies": false,
            "signatureOnAssistantDrafts": true,
            "signatureSets": { "a1": { "defaultId": "s2", "list": [
                { "id": "s1", "name": "", "html": "<p>Autre</p>", "text": "" },
                { "id": "s2", "name": "", "html": "<p><b>Vincent</b><script>x()</script></p>", "text": "" }
            ] } },
            "signatures": { "a2": "Vincent\n<Librix>" }
        });
        cache.pref_set("librix.mail", Some(&settings.to_string())).unwrap();
        let new = draft_of(&mut cache, "a1", &Request { text: "Bonjour".into(), ..Request::default() }).unwrap();
        assert!(new.html.starts_with("<p>Bonjour</p><p><br></p><div data-signature=\"s2\">"), "{}", new.html);
        assert!(new.html.contains("<b>Vincent</b>") && !new.html.contains("Autre"), "{}", new.html);
        assert!(!new.html.contains("<script"), "signature nettoyée : {}", new.html);
        // Ancienne signature en texte simple, échappée.
        let old = draft_of(&mut cache, "a2", &Request { text: "Bonjour".into(), ..Request::default() }).unwrap();
        assert!(old.html.contains("Vincent<br>&lt;Librix&gt;"), "{}", old.html);
        assert_eq!(signature_block(&cache, "inconnu"), "");
        // Case « brouillons préparés par un assistant » décochée, ou absente
        // (réglages d'avant) : aucune signature, même si les autres sont cochées.
        for flag in [json!(false), Value::Null] {
            let mut s = settings.clone();
            s["signatureOnNew"] = json!(true);
            s["signatureOnReplies"] = json!(true);
            s["signatureOnAssistantDrafts"] = flag;
            cache.pref_set("librix.mail", Some(&s.to_string())).unwrap();
            assert_eq!(signature_block(&cache, "a1"), "");
        }
    }
}
