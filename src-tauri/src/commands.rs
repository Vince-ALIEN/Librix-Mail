//! Commandes appelées depuis le frontend via `invoke("nom", { args })`.
//! Tauri convertit les arguments camelCase du JS (`folderId`) en `snake_case`.
//!
//! Deux familles de commandes :
//! - lecture du cache (`list_*`, `get_message` si déjà lu) : immédiate, sans réseau ;
//! - synchronisation (`sync_*`) et actions : réseau, dans un fil dédié
//!   (`spawn_blocking`) pour ne jamais figer l'interface.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use mail_core::{Account, Draft, Folder, FolderRole, MailError, Message, MessageId, MessageSummary, MoveReport};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::attachments;
use crate::cache::Cache;
use crate::config::{self, same_server, AccountConfig};
use crate::router::{
    lock_cache, AccountError, AttachmentInput, DraftContent, FlushReport, PlainReplacement, PrefetchReport, RestoreReport, Router,
    SavedDraft, SearchReport,
};
use crate::sanitize;
use crate::secrets;
use crate::transport;
use crate::AppState;

type CmdResult<T> = Result<T, String>;

/// Note au journal le résultat d'une opération demandée par l'utilisateur
/// (lot RC2) : l'échec toujours, la réussite en mode détaillé.
fn logged<T>(what: &str, result: CmdResult<T>) -> CmdResult<T> {
    match &result {
        Ok(_) => crate::diag::detail(what),
        Err(e) => crate::diag::report(&format_args!("{what} : échec : {e}")),
    }
    result
}

fn lock<T>(m: &Mutex<T>) -> CmdResult<MutexGuard<'_, T>> {
    m.lock().map_err(|_| tr!("état interne verrouillé après une erreur").to_string())
}

async fn blocking<T, F>(f: F) -> CmdResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> CmdResult<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| tr!("tâche interrompue : {e}", e = e))?
}

fn router(state: &State<'_, AppState>) -> Arc<Router> {
    Arc::clone(&state.router)
}

fn cache(state: &State<'_, AppState>) -> Arc<Mutex<Cache>> {
    Arc::clone(&state.cache)
}

fn split_folder(folder_id: &str) -> CmdResult<(&str, &str)> {
    folder_id.split_once(':').ok_or_else(|| tr!("dossier inconnu : {folder}", folder = folder_id))
}

// ------------------------------------------------------------------ lecture du cache

#[tauri::command]
pub(crate) async fn list_accounts(state: State<'_, AppState>) -> CmdResult<Vec<Account>> {
    let _timed = crate::diag::timed("list_accounts");
    let cache = cache(&state);
    blocking(move || lock_cache(&cache).accounts()).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FolderListing {
    folders: Vec<Folder>,
    errors: Vec<AccountError>,
}

/// Arborescence telle qu'en cache : immédiat, même hors ligne.
#[tauri::command]
pub(crate) async fn list_folders(state: State<'_, AppState>) -> CmdResult<FolderListing> {
    let _timed = crate::diag::timed("list_folders");
    let cache = cache(&state);
    blocking(move || Ok(FolderListing { folders: lock_cache(&cache).all_folders()?, errors: Vec::new() })).await
}

/// Relit l'arborescence sur les serveurs, puis renvoie le cache à jour.
///
/// Lot VS2 : la relecture (`LIST`, puis `STATUS` de tous les dossiers, longue
/// sur un compte qui en a beaucoup) passe par la connexion du passage de fond.
/// Celle du routeur principal reste libre pour le dossier affiché, les règles
/// et la recherche, sans ajouter de connexion (au plus trois par compte,
/// décision de Fabrice du 15 décembre 2026).
#[tauri::command]
pub(crate) async fn sync_folders(state: State<'_, AppState>) -> CmdResult<FolderListing> {
    let _timed = crate::diag::timed("sync_folders");
    let (router, background, cache) = (router(&state), Arc::clone(&state.background), cache(&state));
    blocking(move || {
        let errors = background.refresh_folders();
        router.adopt_folders_from(&background);
        Ok(FolderListing { folders: lock_cache(&cache).all_folders()?, errors })
    })
    .await
}

/// Messages d'un dossier tels qu'en cache.
#[tauri::command]
pub(crate) async fn list_messages(state: State<'_, AppState>, folder_id: String) -> CmdResult<Vec<MessageSummary>> {
    let _timed = crate::diag::timed("list_messages");
    let cache = cache(&state);
    blocking(move || {
        let (account, path) = split_folder(&folder_id)?;
        lock_cache(&cache).list(account, path)
    })
    .await
}

/// Conversations d'un dossier (lot U2) : celle de chaque message, et les messages envoyés qui en font partie.
#[tauri::command]
pub(crate) async fn folder_conversations(state: State<'_, AppState>, folder_id: String) -> CmdResult<crate::router::FolderConversations> {
    let _timed = crate::diag::timed("folder_conversations");
    let router = router(&state);
    blocking(move || router.folder_conversations(&folder_id).map_err(|e| e.to_string())).await
}

/// Synchronise un dossier avec son serveur, puis renvoie la liste à jour.
#[tauri::command]
pub(crate) async fn sync_messages(state: State<'_, AppState>, folder_id: String) -> CmdResult<Vec<MessageSummary>> {
    let (router, cache) = (router(&state), cache(&state));
    blocking(move || {
        router.sync_folder(&folder_id).map_err(|e| e.to_string())?;
        let (account, path) = split_folder(&folder_id)?;
        lock_cache(&cache).list(account, path)
    })
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FolderSync {
    folder_id: String,
    /// Liste à jour (en cache si la synchronisation a échoué) ; absente si
    /// elle n'a pas changé depuis la version `known` donnée par l'interface.
    messages: Option<Vec<MessageSummary>>,
    /// Version de la liste, à renvoyer à la synchronisation suivante.
    revision: u64,
    /// `UIDVALIDITY` du dossier (repère des règles, audit P8).
    uid_validity: Option<u32>,
    error: Option<String>,
}

/// Vue unifiée : synchronise plusieurs dossiers d'un coup, les comptes en
/// parallèle. `known` : version de la liste que l'interface a déjà, par
/// dossier ; une liste inchangée n'est ni relue ni envoyée (audit P1 : une
/// boîte de 30 000 messages faisait 10 Mo de JSON à chaque cycle).
#[tauri::command]
pub(crate) async fn sync_messages_many(
    state: State<'_, AppState>,
    folder_ids: Vec<String>,
    known: Option<Vec<Option<u64>>>,
    depth: Option<crate::router::SyncDepth>,
) -> CmdResult<Vec<FolderSync>> {
    let _timed = crate::diag::timed("sync_messages_many");
    let (router, cache) = (router(&state), cache(&state));
    blocking(move || {
        let results = router.sync_many(&folder_ids, depth.unwrap_or_default());
        folder_lists(&cache, folder_ids, results, &known.unwrap_or_default())
    })
    .await
}

/// Comme [`sync_messages_many`], depuis le cache seul, sans interroger les
/// serveurs (lot RC2) : pour des dossiers que l'interface vient de
/// synchroniser. Les règles de la boîte de réception, lancées juste après la
/// synchronisation de la liste affichée, synchronisaient une seconde fois les
/// mêmes boîtes (deux connexions par compte à chaque cycle).
#[tauri::command]
pub(crate) async fn cached_lists(
    state: State<'_, AppState>,
    folder_ids: Vec<String>,
    known: Option<Vec<Option<u64>>>,
) -> CmdResult<Vec<FolderSync>> {
    let cache = cache(&state);
    blocking(move || {
        let results = folder_ids.iter().map(|_| Ok(())).collect();
        folder_lists(&cache, folder_ids, results, &known.unwrap_or_default())
    })
    .await
}

/// Listes des dossiers (`None` quand la version `known` est la même) et
/// résultat de leur synchronisation.
fn folder_lists(
    cache: &Arc<Mutex<Cache>>,
    folder_ids: Vec<String>,
    results: Vec<Result<(), MailError>>,
    known: &[Option<u64>],
) -> CmdResult<Vec<FolderSync>> {
    let c = &mut lock_cache(cache);
    folder_ids
        .into_iter()
        .zip(results)
        .enumerate()
        .map(|(i, (folder_id, r))| {
            let (account, path) = split_folder(&folder_id)?;
            let revision = c.revision(account, path);
            let unchanged = known.get(i).copied().flatten() == Some(revision);
            let messages = if unchanged { None } else { Some(c.list(account, path)?) };
            let uid_validity = c.uid_validity(account, path)?;
            Ok(FolderSync { messages, revision, uid_validity, error: r.err().map(|e| e.to_string()), folder_id })
        })
        .collect()
}

/// Message complet : depuis le cache s'il a déjà été lu, sinon depuis le serveur.
#[tauri::command]
pub(crate) async fn get_message(state: State<'_, AppState>, id: MessageId) -> CmdResult<Message> {
    let _timed = crate::diag::timed("get_message");
    let (router, cache) = (router(&state), cache(&state));
    blocking(move || {
        let cached = lock_cache(&cache).message(id)?;
        let mut message = match cached {
            Some(m) => m,
            None => router.message(id).map_err(|e| e.to_string())?,
        };
        // Accusé déjà envoyé ou refusé (audit S10) : plus de question, même si
        // le serveur n'a pas gardé `$MDNSent`.
        if !message.receipt_to.is_empty() && receipt_done(&cache, &message)? {
            message.receipt_to.clear();
        }
        // Message chiffré (lot D3a) : déchiffré en mémoire, jamais en cache.
        Ok(prepare_body(router.open(id, message)))
    })
    .await
}

/// Corps prêt pour l'interface (lot 4) : l'original, affiché dans le volet de
/// lecture isolé, perd ses redirections automatiques. Le corps nettoyé et le
/// texte ne sont plus calculés ici (audit P7) : en mode Original ils ne
/// servaient qu'à répondre ; l'interface les demande à [`body_views`].
fn prepare_body(mut message: Message) -> Message {
    message.body_html = sanitize::strip_refresh(&message.body_html);
    message
}

/// Corps nettoyé (liste blanche) et texte brut d'un corps HTML (audit P7).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BodyViews {
    /// Corps nettoyé : mode « HTML simplifié », citation, brouillons.
    simple: String,
    /// Texte brut tiré du corps nettoyé : mode « Texte ».
    text: String,
}

fn body_views_of(html: &str) -> BodyViews {
    let simple = sanitize::simplify(html);
    let text = mail_core::compose::html_to_text(&simple);
    BodyViews { simple, text }
}

/// Vues d'un corps rendu par [`get_message`], calculées seulement quand
/// l'affichage ou une réponse en a besoin (audit P7). Le HTML vient de la
/// fenêtre : il repasse par la liste blanche comme tout corps de message, et
/// rien n'est relu ni déchiffré une seconde fois.
#[tauri::command]
pub(crate) async fn body_views(html: String) -> CmdResult<BodyViews> {
    let _timed = crate::diag::timed("body_views");
    if html.len() > MAX_VIEW_HTML {
        return Err(tr!("Corps trop volumineux pour cet affichage : {limit} Mo au plus.", limit = MAX_VIEW_HTML >> 20));
    }
    blocking(move || Ok(body_views_of(&html))).await
}

/// Corps reçu par [`body_views`], au plus : bien au-delà d'un message réel
/// (25 Mo d'images intégrées au plus, voir `images.rs`), même plafond que
/// l'état confié à une fenêtre (`windows::MAX_INIT`).
const MAX_VIEW_HTML: usize = 64 * 1024 * 1024;

#[tauri::command]
pub(crate) async fn set_seen(state: State<'_, AppState>, ids: Vec<MessageId>, seen: bool) -> CmdResult<()> {
    let router = router(&state);
    blocking(move || router.set_flag(&ids, "\\Seen", seen).map_err(|e| e.to_string())).await
}

#[tauri::command]
pub(crate) async fn set_flagged(state: State<'_, AppState>, ids: Vec<MessageId>, flagged: bool) -> CmdResult<()> {
    let router = router(&state);
    blocking(move || router.set_flag(&ids, "\\Flagged", flagged).map_err(|e| e.to_string())).await
}

/// Envoie l'accusé de lecture demandé par le message `id` (lot AR), le note
/// dans le cache (audit S10 : jamais deux fois, même si le serveur ne garde pas
/// le mot-clé), puis le marque `$MDNSent` : la question n'est plus posée.
/// `automatic` : envoyé sans le demander (réglage « Toujours ») ; refusé avec
/// [`RECEIPT_ASK`] quand il faut demander (audit S9, S12).
#[tauri::command]
pub(crate) async fn send_receipt(state: State<'_, AppState>, id: MessageId, automatic: bool) -> CmdResult<()> {
    let (router, cache) = (router(&state), cache(&state));
    blocking(move || {
        let (message, email) = receipt_message(&router, &cache, id)?;
        let account = message.summary.account_id.clone();
        if receipt_done(&cache, &message)? {
            mark_receipt(&router, &cache, id, &message);
            return Ok(());
        }
        let role = router.folder(&message.summary.folder_id).map(|f| f.role);
        if matches!(role, Some(FolderRole::Junk | FolderRole::Trash | FolderRole::Sent | FolderRole::Drafts)) {
            return Err(tr!("Pas d'accusé de lecture pour un message de ce dossier.").into());
        }
        if automatic {
            let me = email.trim().to_ascii_lowercase();
            let direct = message.to_list.iter().chain(&message.cc_list).any(|a| a.trim().eq_ignore_ascii_case(&me));
            if !direct || !message.receipt_check.is_empty() || !crate::mdn::automatic_allowed(&account, unix_now()) {
                return Err(RECEIPT_ASK.into());
            }
        }
        let draft = crate::mdn::report(&message, &email, automatic)?;
        router.send(&account, &draft, None, &[], None).map_err(|e| e.to_string())?;
        if automatic {
            crate::mdn::note_automatic(&account, unix_now());
        }
        mark_receipt(&router, &cache, id, &message);
        Ok(())
    })
    .await
}

/// Secondes depuis 1970.
fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Réponse de `send_receipt` quand l'accusé automatique doit être demandé à
/// l'utilisateur (audit S9) : l'interface montre alors le bandeau.
pub(crate) const RECEIPT_ASK: &str = "receipt:ask";

/// Refuse l'accusé demandé par le message `id` (« Ignorer ») : noté comme un
/// accusé envoyé, la question n'est plus posée (audit S10).
#[tauri::command]
pub(crate) async fn dismiss_receipt(state: State<'_, AppState>, id: MessageId) -> CmdResult<()> {
    let (router, cache) = (router(&state), cache(&state));
    blocking(move || {
        let (message, _) = receipt_message(&router, &cache, id)?;
        mark_receipt(&router, &cache, id, &message);
        Ok(())
    })
    .await
}

/// Désabonne de la liste qui a envoyé le message `id` (lot DS), de la façon
/// qu'il propose : en un clic, par courrier depuis son compte, ou en ouvrant la
/// page dans le navigateur (ces deux-là confirmées dans l'interface). Le
/// message est ensuite marqué ; un échec du mot-clé est seulement noté.
#[tauri::command]
pub(crate) async fn unsubscribe(state: State<'_, AppState>, id: MessageId) -> CmdResult<()> {
    use crate::unsubscribe::Way;
    let (router, cache) = (router(&state), cache(&state));
    blocking(move || {
        let (message, _) = receipt_message(&router, &cache, id)?;
        if mail_core::keywords::contains(&message.summary.flags.keywords, crate::unsubscribe::KEYWORD) {
            return Ok(());
        }
        let role = router.folder(&message.summary.folder_id).map(|f| f.role);
        if matches!(role, Some(FolderRole::Junk | FolderRole::Trash | FolderRole::Sent | FolderRole::Drafts)) {
            return Err(tr!("Pas de désabonnement pour un message de ce dossier.").into());
        }
        let way = Way::parse(&message.unsubscribe).ok_or_else(|| tr!("Ce message ne propose pas de désabonnement.").to_string())?;
        match way {
            Way::OneClick => crate::unsubscribe::one_click(&message.unsubscribe_to)?,
            Way::Mail => {
                let draft = crate::unsubscribe::mail_draft(&message.unsubscribe_to)?;
                router.send(&message.summary.account_id, &draft, None, &[], None).map_err(|e| e.to_string())?;
            }
            Way::Link => crate::oauth::open_browser(&message.unsubscribe_to)?,
        }
        if let Err(e) = router.set_flag(&[id], crate::unsubscribe::KEYWORD, true) {
            crate::diag::report(&e);
        }
        Ok(())
    })
    .await
}

/// Le message `id` et l'adresse de son compte.
fn receipt_message(router: &Router, cache: &Arc<Mutex<Cache>>, id: MessageId) -> Result<(mail_core::Message, String), String> {
    let cached = lock_cache(cache).message(id)?;
    let message = match cached {
        Some(m) => m,
        None => router.message(id).map_err(|e| e.to_string())?,
    };
    let account = message.summary.account_id.clone();
    let config = router.config(&account).ok_or_else(|| tr!("compte {account} introuvable", account = account))?;
    Ok((message, config.email))
}

/// Accusé déjà envoyé ou refusé : mot-clé `$MDNSent` sur le message, ou noté
/// dans le cache (audit S10, S12).
fn receipt_done(cache: &Arc<Mutex<Cache>>, message: &mail_core::Message) -> Result<bool, String> {
    if mail_core::keywords::contains(&message.summary.flags.keywords, crate::mdn::SENT_KEYWORD) {
        return Ok(true);
    }
    if message.message_id.trim().is_empty() {
        return Ok(false);
    }
    lock_cache(cache).receipt_done(&message.summary.account_id, message.message_id.trim())
}

/// Note l'accusé du message dans le cache, puis pose `$MDNSent` sur le
/// serveur. Un échec du mot-clé (serveur qui le refuse, coupure) n'est pas une
/// erreur : l'accusé est parti, et la note du cache suffit (audit S10).
fn mark_receipt(router: &Router, cache: &Arc<Mutex<Cache>>, id: MessageId, message: &mail_core::Message) {
    if !message.message_id.trim().is_empty() {
        if let Err(e) = lock_cache(cache).receipt_done_put(&message.summary.account_id, message.message_id.trim(), unix_now()) {
            crate::diag::report(&e);
        }
    }
    if let Err(e) = router.set_flag(&[id], crate::mdn::SENT_KEYWORD, true) {
        crate::diag::report(&e);
    }
}

/// Pose ou retire une étiquette (lot ET) ; `keyword` : mot-clé IMAP, vérifié
/// par le routeur avant d'être envoyé au serveur.
#[tauri::command]
pub(crate) async fn set_label(state: State<'_, AppState>, ids: Vec<MessageId>, keyword: String, on: bool) -> CmdResult<()> {
    let router = router(&state);
    blocking(move || router.set_label(&ids, &keyword, on).map_err(|e| e.to_string())).await
}

// ------------------------------------------------------------------ déplacements

/// Glisser-déposer ou menu « Déplacer vers » : la cible peut être sur un autre compte.
#[tauri::command]
pub(crate) async fn move_messages(state: State<'_, AppState>, ids: Vec<MessageId>, target_folder_id: String) -> CmdResult<MoveReport> {
    let (router, journal) = (router(&state), Arc::clone(&state.journal));
    blocking(move || {
        // Journal partagé : verrouillé un instant à chaque étape (audit P4).
        router
            .move_or_queue(&journal, &ids, Some(&target_folder_id), None)
            .inspect_err(|e| crate::diag::report(&format_args!("déplacement vers {target_folder_id} impossible : {e}")))
            .map_err(|e| e.to_string())
    })
    .await
}

/// Supprimer / Archiver : chaque message va dans le dossier du rôle de son propre compte.
#[tauri::command]
pub(crate) async fn move_to_role(state: State<'_, AppState>, ids: Vec<MessageId>, role: FolderRole) -> CmdResult<MoveReport> {
    let (router, journal) = (router(&state), Arc::clone(&state.journal));
    blocking(move || {
        router
            .move_or_queue(&journal, &ids, None, Some(role))
            .inspect_err(|e| crate::diag::report(&format_args!("déplacement vers le dossier {role:?} impossible : {e}")))
            .map_err(|e| e.to_string())
    })
    .await
}

// ------------------------------------------------------------------ indésirables

/// « Signaler comme indésirable » (`junk`) ou « Ce n'est pas un indésirable »
/// (lot SP1) ; chaque signalement est appris par le filtre (lot SP2).
#[tauri::command]
pub(crate) async fn report_junk(state: State<'_, AppState>, ids: Vec<MessageId>, junk: bool) -> CmdResult<JunkReport> {
    let (router, journal) = (router(&state), Arc::clone(&state.journal));
    blocking(move || {
        let (report, undo) = router
            .report_junk(&journal, &ids, junk)
            .inspect_err(|e| crate::diag::report(&format_args!("signalement d'indésirable impossible : {e}")))
            .map_err(|e| e.to_string())?;
        Ok(JunkReport { report, undo })
    })
    .await
}

/// Signalement fait (lot SP1) : messages déplacés, et de quoi l'annuler.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JunkReport {
    #[serde(flatten)]
    report: MoveReport,
    undo: Vec<crate::router::JunkUndo>,
}

/// « Annuler » après un signalement (lot SP1) : le filtre l'oublie, les
/// mots-clés sont retirés, les messages reviennent d'où ils venaient.
#[tauri::command]
pub(crate) async fn undo_junk(state: State<'_, AppState>, undo: Vec<crate::router::JunkUndo>) -> CmdResult<MoveReport> {
    let (router, journal) = (router(&state), Arc::clone(&state.journal));
    blocking(move || Ok(router.undo_junk(&journal, &undo))).await
}

/// État du filtre des indésirables (lot SP2) : messages appris dans chaque
/// sens, et s'il en sait assez pour trier.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JunkStatus {
    spam: u32,
    ham: u32,
    /// Signalements nécessaires dans chaque sens avant le tri automatique.
    needed: u32,
    ready: bool,
}

fn junk_status_of(cache: &Mutex<Cache>) -> CmdResult<JunkStatus> {
    let (spam, ham) = lock_cache(cache).spam_totals()?;
    let needed = crate::spam::MIN_EACH_WAY;
    Ok(JunkStatus { spam, ham, needed, ready: spam >= needed && ham >= needed })
}

#[tauri::command]
pub(crate) async fn junk_status(state: State<'_, AppState>) -> CmdResult<JunkStatus> {
    let cache = cache(&state);
    blocking(move || junk_status_of(&cache)).await
}

/// Messages appris au plus par dossier au démarrage à partir des dossiers.
const JUNK_BOOTSTRAP_LIMIT: usize = 500;

/// « Apprendre de mes dossiers » (lot SP2) : le filtre apprend des
/// indésirables déjà rangés et des messages lus des boîtes de réception.
#[tauri::command]
pub(crate) async fn junk_bootstrap(state: State<'_, AppState>) -> CmdResult<JunkStatus> {
    let _timed = crate::diag::timed("junk_bootstrap");
    let (router, cache) = (router(&state), cache(&state));
    blocking(move || {
        let (spam, ham) = router.junk_bootstrap(JUNK_BOOTSTRAP_LIMIT).map_err(|e| e.to_string())?;
        crate::diag::detail(&format_args!("filtre des indésirables : {spam} indésirable(s) et {ham} légitime(s) appris des dossiers"));
        junk_status_of(&cache)
    })
    .await
}

/// « Oublier l'apprentissage » (lot SP2) : le filtre repart de zéro.
#[tauri::command]
pub(crate) async fn junk_forget(state: State<'_, AppState>) -> CmdResult<JunkStatus> {
    let cache = cache(&state);
    blocking(move || {
        lock_cache(&cache).spam_forget()?;
        crate::diag::report(&"filtre des indésirables : apprentissage oublié");
        junk_status_of(&cache)
    })
    .await
}

/// Messages classés indésirables par le tri automatique (lot SP3).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JunkSortReport {
    /// Identifiants (avant déplacement) des messages classés.
    classified: Vec<MessageId>,
    report: MoveReport,
}

/// Tri automatique des nouveaux messages (lot SP3), après les règles de
/// l'utilisateur : chaque message au-delà du seuil de `sensitivity` va dans
/// les indésirables. Jamais pour un compte de `excluded`, un contact du
/// carnet, une adresse à qui l'utilisateur a déjà écrit, ni un message dont
/// la signature S/MIME est vérifiée ; rien tant que le filtre n'a pas assez
/// de signalements. Rien n'est appris.
#[tauri::command]
pub(crate) async fn junk_sort(
    state: State<'_, AppState>,
    ids: Vec<MessageId>,
    sensitivity: crate::spam::Sensitivity,
    excluded: Vec<String>,
) -> CmdResult<JunkSortReport> {
    let _timed = crate::diag::timed("junk_sort");
    let (router, journal, cache) = (router(&state), Arc::clone(&state.journal), cache(&state));
    blocking(move || {
        let empty = || JunkSortReport { classified: Vec::new(), report: MoveReport::default() };
        let (spam_total, ham_total) = lock_cache(&cache).spam_totals()?;
        if spam_total < crate::spam::MIN_EACH_WAY || ham_total < crate::spam::MIN_EACH_WAY || ids.is_empty() {
            return Ok(empty());
        }
        let contacts: std::collections::HashSet<String> =
            crate::pim::contacts(&cache)?.into_iter().flat_map(|c| c.emails).map(|e| e.trim().to_lowercase()).collect();
        let threshold = sensitivity.threshold();
        let mut classified = Vec::new();
        for id in ids {
            let Some((account, source)) = router.spam_source(id).map_err(|e| e.to_string())? else { continue };
            let sender = source.from_email.trim().to_lowercase();
            if excluded.contains(&account)
                || source.verified_signature
                || contacts.contains(&sender)
                || lock_cache(&cache).written_to(&sender)?
            {
                continue;
            }
            let tokens = crate::spam::tokens_of(&source);
            let counts = lock_cache(&cache).spam_counts(&tokens)?;
            let score = crate::spam::score(&counts, spam_total, ham_total);
            if score >= threshold {
                // Journal de vérification, sans rien du message lui-même.
                crate::diag::detail(&format_args!("indésirable classé (compte {account}, score {score:.3})"));
                classified.push(id);
            }
        }
        if classified.is_empty() {
            return Ok(empty());
        }
        let report = router.classify_junk(&journal, &classified).map_err(|e| e.to_string())?;
        Ok(JunkSortReport { classified, report })
    })
    .await
}

// ------------------------------------------------------------------ envoi

/// Pièces jointes reprises d'un autre message : seulement celles que la
/// fenêtre qui a ouvert la rédaction lui a confiées (relecture du 10 novembre 2026).
fn check_sources(window: &tauri::WebviewWindow, attachments: &[AttachmentInput]) -> CmdResult<()> {
    let label = window.label();
    if attachments.iter().filter_map(|a| a.message_id).all(|id| crate::windows::may_reuse(label, id)) {
        Ok(())
    } else {
        Err(tr!("Pièce jointe d'un autre message refusée.").into())
    }
}

/// Message confié à l'envoi en arrière-plan (lot E5). S'il n'a pas été rendu par
/// [`SendJob::take`] quand le garde est détruit, c'est que l'envoi a paniqué : le
/// message revient à la fenêtre principale comme un échec, au lieu de laisser
/// « Envoi en cours… » sans suite.
///
/// `report` annonce l'échec (à la fenêtre principale ; à un test, lot E5b).
struct SendJob<R: FnMut(crate::windows::SendFailed)> {
    report: R,
    message: Option<crate::windows::Returned>,
}

impl<R: FnMut(crate::windows::SendFailed)> SendJob<R> {
    /// Le message, rendu à l'appelant : le garde n'annoncera plus rien.
    fn take(&mut self) -> Option<crate::windows::Returned> {
        self.message.take()
    }
}

impl<R: FnMut(crate::windows::SendFailed)> Drop for SendJob<R> {
    fn drop(&mut self) {
        if let Some(message) = self.message.take() {
            let error = tr!("Erreur interne pendant l'envoi : vérifiez « Éléments envoyés » avant de renvoyer.").to_owned();
            (self.report)(crate::windows::SendFailed { error, message });
        }
    }
}

/// Échec d'un envoi en arrière-plan : notification du bureau (la fenêtre
/// principale est peut-être cachée dans la zone de notification), puis le
/// message rendu à la fenêtre principale, qui rouvre la rédaction.
pub(crate) fn send_failed(app: &tauri::AppHandle, message: crate::windows::SendFailed) {
    crate::idle::desktop_notify(app, tr!("Message non envoyé"), &message.error, "dialog-error", "email", &crate::idle::Target::Window);
    crate::windows::send_failed(app, message);
}

/// Envoie un message en arrière-plan (lot E1) : rend la main dès que le message
/// est vérifié et déposé dans la boîte d'envoi (lot BE1), pour que la fenêtre
/// de rédaction se ferme aussitôt. Le résultat arrive à la fenêtre
/// principale : envoyé (`sent`), ou échoué (`sendFailed`, avec le message,
/// qu'elle rouvre). La copie de secours de la fenêtre n'est retirée qu'une
/// fois le message parti.
///
/// `answered_id` : message auquel on répond (marqué « répondu ») ; `draft_id` :
/// brouillon enregistré de ce message (supprimé après l'envoi) ; `delay` :
/// secondes pendant lesquelles l'envoi peut être annulé (`cancel_send`, lot W1 ;
/// au plus 30, et seulement avec une clé d'envoi valide).
///
/// Un message à chiffrer n'est jamais gardé en clair, même dans le cache : il
/// ne passe pas par la boîte d'envoi, et son délai est tenu en mémoire.
#[tauri::command]
#[expect(clippy::too_many_arguments, reason = "arguments d'une commande Tauri, nommés par l'interface")]
pub(crate) async fn send_message(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    account_id: String,
    draft: Draft,
    answered_id: Option<MessageId>,
    attachments: Option<Vec<AttachmentInput>>,
    draft_id: Option<MessageId>,
    delay: Option<u32>,
) -> CmdResult<Option<i64>> {
    let attachments = attachments.unwrap_or_default();
    check_sources(&window, &attachments)?;
    draft.validate()?;
    let delay = delay
        .filter(|&secs| secs > 0 && mail_core::compose::send_key_bytes(&draft.send_key).is_some())
        .map(|secs| std::time::Duration::from_secs(u64::from(secs)));
    let cache = Arc::clone(&state.cache);
    let message = crate::windows::Returned { account_id, draft, attachments, answered_id, draft_id, window: window.label().to_owned() };
    if message.draft.encrypt {
        return send_from_memory(app, router(&state), cache, &state.held_sends, message, delay);
    }
    // Déposé avant de rendre la main : « Annuler » marche dès que la rédaction se ferme.
    let held = delay.is_some();
    let due_at = blocking(move || crate::outbox::enqueue(&cache, message, delay)).await?;
    crate::outbox::wake();
    Ok(held.then(|| due_at.saturating_mul(1000)))
}

/// Envoi d'un message à chiffrer : retenu en mémoire le temps de son délai,
/// puis envoyé, dans son propre fil. Rend l'heure d'envoi (millisecondes
/// Unix) d'un message retenu.
fn send_from_memory(
    app: tauri::AppHandle,
    router: Arc<Router>,
    cache: Arc<Mutex<Cache>>,
    held: &Arc<crate::outbox::HeldSends>,
    message: crate::windows::Returned,
    delay: Option<std::time::Duration>,
) -> CmdResult<Option<i64>> {
    let held = Arc::clone(held);
    let until = delay.map(crate::outbox::held_until_ms);
    // Retenu avant de rendre la main : « Annuler » marche dès que la rédaction se ferme.
    let retained = match delay {
        // Même clé déjà retenue : ce message est déjà en route (double envoi).
        Some(delay) => match held.hold(&message.draft.send_key) {
            Some(flag) => Some((flag, delay)),
            None => return Err(tr!("Ce message est déjà en attente d'envoi.").into()),
        },
        None => None,
    };
    std::thread::spawn(move || {
        if let Some((flag, delay)) = retained {
            if held.wait(&message.draft.send_key, &flag, delay) == crate::outbox::Outcome::Cancelled {
                // Annulé : rien n'est parti ; la rédaction est rouverte, sans erreur
                // ni notification du bureau (c'est l'utilisateur qui l'a demandé).
                crate::windows::send_cancelled(&app, crate::windows::SendCancelled { message });
                return;
            }
        }
        deliver(&app, &router, &cache, message);
    });
    Ok(until)
}

/// Envoie un message à chiffrer, retenu en mémoire (la boîte d'envoi a son
/// propre chemin, `outbox::send`, avec ses nouveaux essais), et annonce le
/// résultat à la fenêtre principale : envoyé (`sent`), ou rendu à la
/// rédaction (`sendFailed`), même si l'envoi panique. Tourne dans le fil de
/// l'appelant (un fil d'envoi, jamais celui de l'interface).
pub(crate) fn deliver(app: &tauri::AppHandle, router: &Router, cache: &Arc<Mutex<Cache>>, message: crate::windows::Returned) {
    // Le message reste dans le garde pendant l'envoi, qui ne fait que le lire :
    // aucune copie, et il est rendu à la rédaction même si l'envoi panique.
    let panicked = app.clone();
    let mut job = SendJob { report: move |failed| send_failed(&panicked, failed), message: Some(message) };
    let Some(pending) = job.message.as_ref() else { return };
    let result = attempt(router, pending);
    let Some(message) = job.take() else { return };
    match result {
        Ok(report) => send_succeeded(app, cache, message, &report),
        Err(e) => send_failed(app, crate::windows::SendFailed { error: e.to_string(), message }),
    }
}

/// Un essai d'envoi de `message` (lot BE2 : la boîte d'envoi décide de la
/// suite d'après [`crate::router::SendError::fate`]), noté au journal.
pub(crate) fn attempt(router: &Router, message: &crate::windows::Returned) -> Result<crate::router::SendReport, crate::router::SendError> {
    let result = router.send(&message.account_id, &message.draft, message.answered_id, &message.attachments, message.draft_id);
    // Journal (lot RC2) : ni destinataires ni objet, seulement le compte et le résultat.
    match &result {
        Ok(_) => crate::diag::report(&format_args!("message envoyé depuis {}", message.account_id)),
        Err(e) => crate::diag::report(&format_args!("envoi depuis {} échoué ({:?}) : {e}", message.account_id, e.fate)),
    }
    result
}

/// Message parti : copie de secours retirée, destinataires retenus pour la
/// complétion, puis compte rendu à la fenêtre principale.
pub(crate) fn send_succeeded(
    app: &tauri::AppHandle,
    cache: &Arc<Mutex<Cache>>,
    message: crate::windows::Returned,
    report: &crate::router::SendReport,
) {
    // Message programmé (lot W2) : pas de fenêtre, donc pas de copie de secours.
    if !message.window.is_empty() {
        crate::windows::drop_backup(cache, &message.window);
    }
    // Destinataires proposés à la complétion (lot J13) ; un échec
    // ici ne change rien à l'envoi, déjà fait.
    if let Err(e) = crate::pim::note_sent(cache, &message.account_id, &message.draft) {
        crate::diag::report(&e);
    }
    let draft_saved = message.draft_id.is_some();
    crate::windows::send_succeeded(app, report, message.account_id, message.answered_id);
    if draft_saved {
        crate::windows::drafts_changed(app);
    }
}

// ------------------------------------------------------------------ messages programmés (lot W2)

/// Message programmé, en attente d'un nouvel essai (lot BE2) ou en cours
/// d'envoi (lot BE3), tel que la fenêtre principale le liste.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ScheduledItem {
    id: i64,
    account_id: String,
    /// Heure d'envoi, ou du nouvel essai, en secondes Unix.
    send_at: i64,
    subject: String,
    to: Vec<String>,
    /// Nouvel essai après un échec (lot BE2) : la raison de l'échec ; `None`
    /// pour un message programmé.
    retry: Option<RetryInfo>,
    /// En cours d'envoi (lot BE3) : ni modifiable, ni supprimable.
    sending: bool,
}

/// Échec d'un message en attente d'un nouvel essai (lot BE2).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RetryInfo {
    /// Nouveaux essais déjà faits.
    attempts: u32,
    reason: String,
}

/// Programme un message pour `send_at` (secondes Unix, au plus un an plus
/// tard ; une heure à peine passée l'envoie au prochain passage). Il est
/// gardé dans le cache chiffré et envoyé par [`crate::outbox`] ; la copie
/// de secours de la fenêtre est retirée. Refusé pour un message à chiffrer :
/// il n'est jamais gardé en clair, même dans le cache (décision du 24 novembre 2026).
#[tauri::command]
#[expect(clippy::too_many_arguments, reason = "arguments d'une commande Tauri, nommés par l'interface")]
pub(crate) async fn schedule_send(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    account_id: String,
    draft: Draft,
    answered_id: Option<MessageId>,
    attachments: Option<Vec<AttachmentInput>>,
    send_at: i64,
) -> CmdResult<i64> {
    let attachments = attachments.unwrap_or_default();
    check_sources(&window, &attachments)?;
    draft.validate()?;
    if draft.encrypt {
        return Err(tr!("Un message à chiffrer ne peut pas être programmé : envoyez-le maintenant.").into());
    }
    let now = crate::outbox::now();
    if send_at < now - crate::outbox::GRACE || send_at > now + crate::outbox::MAX_AHEAD {
        return Err(tr!("Heure d'envoi invalide : choisissez une heure à venir, dans l'année.").into());
    }
    let label = window.label().to_owned();
    let message = crate::windows::Returned { account_id, draft, attachments, answered_id, draft_id: None, window: String::new() };
    let cache = cache(&state);
    let id = blocking(move || crate::outbox::schedule(&cache, message, send_at, &label)).await?;
    crate::windows::scheduled_changed(&app, Some(send_at));
    Ok(id)
}

/// Messages programmés, du plus proche au plus lointain.
#[tauri::command]
pub(crate) async fn scheduled_list(state: State<'_, AppState>) -> CmdResult<Vec<ScheduledItem>> {
    let cache = cache(&state);
    blocking(move || {
        let rows = lock_cache(&cache).outbox_scheduled()?;
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let message = crate::outbox::Queued::read(&row.data)
                    .inspect_err(|e| crate::diag::report(&format!("message programmé illisible : {e}")))
                    .ok()?;
                let retry = (row.state == crate::cache::OutboxState::Retry)
                    .then(|| RetryInfo { attempts: row.attempts, reason: crate::outbox::reason(&row.last_error) });
                Some(ScheduledItem {
                    id: row.id,
                    account_id: row.account,
                    send_at: row.due_at,
                    subject: message.draft.subject,
                    to: message.draft.to,
                    retry,
                    sending: row.state == crate::cache::OutboxState::Sending,
                })
            })
            .collect())
    })
    .await
}

/// Retire un message programmé et le rend (pour le modifier, ou rien pour le
/// supprimer) ; `None` s'il est déjà parti.
#[tauri::command]
pub(crate) async fn unschedule(state: State<'_, AppState>, app: tauri::AppHandle, id: i64) -> CmdResult<Option<crate::windows::Returned>> {
    let cache = cache(&state);
    let message = blocking(move || crate::outbox::unschedule(&cache, id)).await;
    crate::windows::scheduled_changed(&app, None);
    message
}

/// Envoie tout de suite un message programmé (en arrière-plan, comme un envoi
/// ordinaire) ; `false` s'il est déjà parti.
#[tauri::command]
pub(crate) async fn send_scheduled_now(state: State<'_, AppState>, id: i64) -> CmdResult<bool> {
    let cache = cache(&state);
    let found = blocking(move || lock_cache(&cache).outbox_reschedule(id, 0)).await?;
    if found {
        crate::outbox::wake();
    }
    Ok(found)
}

/// Messages en échec définitif (lot BE2), retirés de la boîte d'envoi : la
/// fenêtre principale rouvre la rédaction de chacun, à son ouverture et à
/// chaque avis `outboxFailed`.
#[tauri::command]
pub(crate) async fn take_failed_sends(state: State<'_, AppState>) -> CmdResult<Vec<crate::windows::SendFailed>> {
    let cache = cache(&state);
    blocking(move || crate::outbox::take_failed(&cache)).await
}

/// Réseau revenu (lot BE2) : les messages en attente d'un nouvel essai partent tout de suite.
#[tauri::command]
pub(crate) async fn retry_sends_now(state: State<'_, AppState>) -> CmdResult<()> {
    let cache = cache(&state);
    blocking(move || {
        crate::outbox::retry_now(&cache);
        Ok(())
    })
    .await
}

/// Annule un envoi encore retenu par son délai (lot W1) ; `false` s'il est
/// déjà parti. Le message annulé revient à la fenêtre principale
/// (`sendCancelled`), qui rouvre la rédaction.
#[tauri::command]
#[expect(clippy::needless_pass_by_value, reason = "Tauri ne passe l'état et les arguments que par valeur")]
pub(crate) fn cancel_send(state: State<'_, AppState>, app: tauri::AppHandle, send_key: String) -> bool {
    let started = std::time::Instant::now();
    // Ce qu'est devenu l'envoi : annulé (et comment), ou non, avec la raison pour le journal.
    let (cancelled, outcome) = match crate::outbox::cancel(&state.cache, &send_key) {
        Ok(Some(message)) => {
            crate::windows::send_cancelled(&app, crate::windows::SendCancelled { message });
            (true, "rendu à la rédaction")
        }
        // Pas dans la boîte d'envoi : un message à chiffrer, retenu en mémoire.
        Ok(None) if state.held_sends.cancel(&send_key) => (true, "message à chiffrer, annulé"),
        Ok(None) => (false, "trop tard ou inconnu"),
        Err(e) => {
            crate::diag::report(&e);
            (false, "erreur du cache")
        }
    };
    // Journal détaillé (mesure, essai de BE1 du 14 décembre 2026 : un envoi annulé est parti).
    let valid = if mail_core::compose::send_key_bytes(&send_key).is_some() { "oui" } else { "non" };
    crate::diag::detail(&format_args!(
        "boîte d'envoi : annulation demandée, {outcome} (clé d'envoi valide : {valid}, {} ms)",
        started.elapsed().as_millis()
    ));
    cancelled
}

// ------------------------------------------------------------------ brouillons

/// Enregistre le brouillon dans « Brouillons » (remplace la version `replace`).
#[tauri::command]
pub(crate) async fn save_draft(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    account_id: String,
    draft: Draft,
    attachments: Option<Vec<AttachmentInput>>,
    replace: Option<MessageId>,
    allow_plain: Option<bool>,
) -> CmdResult<SavedDraft> {
    let router = router(&state);
    let attachments = attachments.unwrap_or_default();
    check_sources(&window, &attachments)?;
    // Brouillon chiffré remplacé en clair seulement sur demande de la rédaction (audit S4).
    let plain = if allow_plain == Some(true) { PlainReplacement::Confirmed } else { PlainReplacement::Refused };
    blocking(move || router.save_draft(&account_id, draft, attachments, replace, plain).map_err(|e| e.to_string())).await
}

#[tauri::command]
pub(crate) async fn discard_draft(state: State<'_, AppState>, id: MessageId) -> CmdResult<()> {
    let router = router(&state);
    blocking(move || router.discard_draft(id).map_err(|e| e.to_string())).await
}

/// Contenu d'un brouillon, pour reprendre sa rédaction.
#[tauri::command]
pub(crate) async fn open_draft(state: State<'_, AppState>, id: MessageId) -> CmdResult<DraftContent> {
    let router = router(&state);
    blocking(move || {
        let mut draft = router.draft_content(id).map_err(|e| e.to_string())?;
        // Un brouillon peut venir d'ailleurs (autre logiciel, filtre, glisser-
        // déposer) : nettoyé comme une citation avant d'entrer dans l'éditeur (S4).
        draft.html = sanitize::simplify(&draft.html);
        Ok(draft)
    })
    .await
}

// ------------------------------------------------------------------ recherche

/// Messages par page d'une recherche dans le cache (lot VT3) : la suite est
/// demandée quand la liste arrive au bout.
const SEARCH_PAGE: usize = 200;

/// Recherche immédiate dans le cache (fonctionne hors connexion), par pages :
/// la première sans `after`, la suivante après le dernier message rendu
/// (lot VT3).
#[tauri::command]
pub(crate) async fn search_local(
    state: State<'_, AppState>,
    query: String,
    after: Option<crate::cache::SearchCursor>,
) -> CmdResult<crate::cache::LocalSearch> {
    let _timed = crate::diag::timed("search_local");
    let cache = cache(&state);
    // Recherche mal écrite (date illisible, critère inconnu) : message clair (lot E7).
    let query = mail_core::search::SearchQuery::parse(&query)?;
    blocking(move || lock_cache(&cache).search_page(&query, after, SEARCH_PAGE)).await
}

/// Recherche sur les serveurs, dans tous les dossiers de tous les comptes.
#[tauri::command]
pub(crate) async fn search_messages(state: State<'_, AppState>, query: String) -> CmdResult<SearchReport> {
    let _timed = crate::diag::timed("search_messages");
    let router = router(&state);
    let query = mail_core::search::SearchQuery::parse(&query)?;
    blocking(move || Ok(router.search(&query))).await
}

// ------------------------------------------------------------------ contacts et agenda

fn account_configs(state: &State<'_, AppState>) -> CmdResult<Vec<AccountConfig>> {
    Ok(lock(&state.configs)?.clone())
}

/// Relit carnets et agendas sur les serveurs (CardDAV/CalDAV).
#[tauri::command]
pub(crate) async fn pim_sync(state: State<'_, AppState>) -> CmdResult<crate::pim::SyncReport> {
    let (configs, cache) = (account_configs(&state)?, cache(&state));
    let report = blocking(move || Ok(crate::pim::sync_all(&cache, &configs))).await?;
    // Journal (lot RC2) : erreurs des contacts et agendas, bilan en mode détaillé.
    for e in &report.errors {
        crate::diag::report(&format_args!("contacts et agendas de {} : {}", e.account_id, e.message));
    }
    crate::diag::detail(&format_args!("contacts et agendas synchronisés : {} contact(s), {} rendez-vous", report.contacts, report.events));
    Ok(report)
}

#[tauri::command]
pub(crate) async fn pim_collections(state: State<'_, AppState>) -> CmdResult<Vec<crate::cache::PimCollection>> {
    let cache = cache(&state);
    blocking(move || crate::pim::collections(&cache)).await
}

#[tauri::command]
pub(crate) async fn contacts_list(state: State<'_, AppState>) -> CmdResult<Vec<crate::pimfmt::Contact>> {
    let cache = cache(&state);
    blocking(move || crate::pim::contacts(&cache)).await
}

#[tauri::command]
pub(crate) async fn contact_save(
    state: State<'_, AppState>,
    contact: crate::pimfmt::Contact,
    collection: String,
) -> CmdResult<crate::pimfmt::Contact> {
    let (configs, cache) = (account_configs(&state)?, cache(&state));
    blocking(move || crate::pim::save_contact(&cache, &configs, contact, &collection, None)).await
}

#[tauri::command]
pub(crate) async fn events_list(state: State<'_, AppState>) -> CmdResult<Vec<crate::pimfmt::Event>> {
    let cache = cache(&state);
    blocking(move || crate::pim::events(&cache)).await
}

/// Tâches de tous les agendas (lot TA).
#[tauri::command]
pub(crate) async fn tasks_list(state: State<'_, AppState>) -> CmdResult<Vec<crate::pimfmt::Task>> {
    let cache = cache(&state);
    blocking(move || crate::pim::tasks(&cache)).await
}

/// Crée ou modifie une tâche dans l'agenda `collection` (lot TA) ; la
/// suppression passe par `pim_delete`, comme pour un rendez-vous.
#[tauri::command]
pub(crate) async fn task_save(state: State<'_, AppState>, task: crate::pimfmt::Task, collection: String) -> CmdResult<crate::pimfmt::Task> {
    let (configs, cache) = (account_configs(&state)?, cache(&state));
    blocking(move || crate::pim::save_task(&cache, &configs, task, &collection)).await
}

#[tauri::command]
pub(crate) async fn event_save(
    state: State<'_, AppState>,
    event: crate::pimfmt::Event,
    collection: String,
    raw: Option<String>,
) -> CmdResult<crate::pimfmt::Event> {
    let (configs, cache) = (account_configs(&state)?, cache(&state));
    blocking(move || crate::pim::save_event(&cache, &configs, event, &collection, raw.as_deref())).await
}

/// Source d'un contact ou d'un rendez-vous (vCard, iCalendar ou JSON de
/// l'API), telle que le serveur l'a donnée : pour comprendre un rendez-vous
/// mal lu (lot H1b).
#[tauri::command]
pub(crate) async fn pim_source(state: State<'_, AppState>, id: String) -> CmdResult<String> {
    let cache = cache(&state);
    blocking(move || Ok(lock_cache(&cache).pim_get(&id)?.map_or_default(|(_, _, item)| item.raw))).await
}

/// Supprime un contact ou un rendez-vous (toute la série).
#[tauri::command]
pub(crate) async fn pim_delete(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let (configs, cache) = (account_configs(&state)?, cache(&state));
    blocking(move || crate::pim::delete_item(&cache, &configs, &id)).await
}

/// Adresses proposées pendant la saisie d'un destinataire.
#[tauri::command]
pub(crate) async fn address_suggest(state: State<'_, AppState>, query: String) -> CmdResult<Vec<crate::pim::Suggestion>> {
    let _timed = crate::diag::timed("address_suggest");
    let cache = cache(&state);
    blocking(move || crate::pim::suggest(&cache, &query)).await
}

/// Écarte une adresse collectée de la complétion (lot J13) ; un contact du
/// carnet reste proposé.
#[tauri::command]
pub(crate) async fn forget_address(state: State<'_, AppState>, email: String) -> CmdResult<()> {
    let cache = cache(&state);
    blocking(move || crate::pim::forget_address(&cache, &email)).await
}

/// Invitation reçue (pièce jointe `.ics`) : rendez-vous qu'elle contient, et le calendrier brut.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Invitation {
    events: Vec<crate::pimfmt::Event>,
    raw: String,
    /// `METHOD` du calendrier (`REQUEST`, `CANCEL`, `REPLY`…), vide s'il n'y en a pas.
    method: String,
    /// Comptes qui peuvent répondre : celui qui a reçu l'invitation d'abord,
    /// puis les autres comptes invités (lot H1b) ; vide si le compte n'est pas connu.
    addresses: Vec<MyAddress>,
}

/// Compte qui peut répondre à une invitation, et sa réponse déjà donnée.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MyAddress {
    account: String,
    email: String,
    name: String,
    /// Réponse déjà donnée à cette version (lot H1) : `accepted`, `tentative`
    /// ou `declined`.
    answer: Option<String>,
}

/// Comptes qui peuvent répondre à `events` : `received` (le compte qui l'a
/// reçue), puis ceux dont l'adresse figure parmi les invités.
fn answering_accounts(configs: Vec<AccountConfig>, received: Option<&str>, events: &[crate::pimfmt::Event]) -> Vec<AccountConfig> {
    let invited = |c: &AccountConfig| events.iter().any(|e| e.attendees.iter().any(|a| a.email.eq_ignore_ascii_case(&c.email)));
    let (mut first, others): (Vec<_>, Vec<_>) = configs.into_iter().partition(|c| Some(c.id.as_str()) == received);
    first.extend(others.into_iter().filter(invited));
    first
}

#[tauri::command]
pub(crate) async fn read_invitation(
    state: State<'_, AppState>,
    id: MessageId,
    index: u32,
    account_id: Option<String>,
) -> CmdResult<Invitation> {
    let (router, cache) = (router(&state), cache(&state));
    blocking(move || {
        let a = router.attachment(id, index).map_err(|e| e.to_string())?;
        let raw = String::from_utf8_lossy(&a.data).into_owned();
        let events = crate::pimfmt::parse_ical(&raw);
        if events.is_empty() {
            return Err(tr!("Aucun rendez-vous dans ce fichier.").into());
        }
        let method = crate::pimfmt::calendar_method(&raw);
        // Même rendez-vous que la réponse : la série, sinon le premier.
        let main = events.iter().find(|e| e.recurrence_id.is_empty()).or_else(|| events.first());
        let mut addresses = Vec::new();
        if account_id.is_some() {
            for c in answering_accounts(router.configs(), account_id.as_deref(), &events) {
                let answer =
                    main.map(|e| lock_cache(&cache).answer_for(&c.id, &e.uid, e.recurrence_id.trim(), e.sequence)).transpose()?.flatten();
                addresses.push(MyAddress { account: c.id, email: c.email, name: c.display_name, answer });
            }
        }
        Ok(Invitation { events, raw, method, addresses })
    })
    .await
}

/// Réponse à une invitation (lot H1) : l'invitation où la ligne du compte porte
/// la réponse, à garder dans l'agenda.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InvitationAnswer {
    raw: String,
}

/// Réponse choisie dans l'interface, pour [`answer_invitation`] et [`answer_event`].
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReplyChoice {
    /// `accepted`, `tentative` ou `declined`.
    answer: String,
    /// Envoyer la réponse à l'organisateur ; sinon, seul l'agenda change
    /// (invitation reçue par une liste, par exemple).
    send: bool,
    /// Date du rendez-vous mise en forme par l'interface, pour le message.
    when: Option<String>,
    /// Autre compte invité au nom duquel répondre (lot H1b).
    as_account: Option<String>,
}

/// Répond à une invitation reçue sur le compte `account_id`. Avec `send`, la
/// réponse part à l'organisateur (iMIP) et sa copie va dans « Éléments envoyés ».
#[tauri::command]
pub(crate) async fn answer_invitation(
    state: State<'_, AppState>,
    id: MessageId,
    index: u32,
    account_id: String,
    reply: ReplyChoice,
) -> CmdResult<InvitationAnswer> {
    let (router, cache) = (router(&state), cache(&state));
    blocking(move || {
        let ReplyChoice { answer, send, when, as_account } = reply;
        let answer = crate::imip::PartStat::parse(&answer).ok_or_else(|| tr!("Réponse inconnue.").to_string())?;
        let a = router.attachment(id, index).map_err(|e| e.to_string())?;
        let raw = String::from_utf8_lossy(&a.data).into_owned();
        // Le compte qui a reçu l'invitation, ou un autre compte invité.
        let chosen = as_account.unwrap_or_else(|| account_id.clone());
        let config = answering_accounts(router.configs(), Some(&account_id), &crate::pimfmt::parse_ical(&raw))
            .into_iter()
            .find(|c| c.id == chosen)
            .ok_or_else(|| tr!("Ce compte n'est pas invité à ce rendez-vous.").to_string())?;
        let account_id = config.id.clone();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let stamp = crate::pim::utc_stamp(i64::try_from(now).unwrap_or(0));
        let reply = crate::imip::reply(&raw, &config.email, &config.display_name, answer, &stamp)?;
        if send {
            // Compte sans nom affiché : son adresse, pour que la phrase ait un sujet.
            let who = if config.display_name.trim().is_empty() { &config.email } else { &config.display_name };
            // Date mise en forme par l'interface : texte seulement, borné.
            let when: String = when.unwrap_or_default().chars().filter(|c| !c.is_control()).take(200).collect();
            let (subject, html) = crate::imip::message(&reply, answer, who, &when);
            let draft = Draft {
                to: vec![reply.organizer.clone()],
                subject,
                html,
                calendar: Some(mail_core::compose::OutgoingCalendar { method: "REPLY".into(), ics: reply.ics }),
                ..Draft::default()
            };
            router.send(&account_id, &draft, None, &[], None).map_err(|e| e.to_string())?;
        }
        lock_cache(&cache).answer_put(&account_id, &reply.uid, &reply.recurrence, answer.name(), reply.sequence)?;
        Ok(InvitationAnswer { raw: reply.updated })
    })
    .await
}

/// Répond à une invitation déposée dans l'agenda (lot H1b) : `id` est le
/// rendez-vous en cache ; `reply` comme pour [`answer_invitation`].
/// Le serveur (planification `CalDAV`) ou l'API d'Outlook.com prévient
/// l'organisateur ; sinon la réponse part par courrier.
#[tauri::command]
pub(crate) async fn answer_event(state: State<'_, AppState>, id: String, reply: ReplyChoice) -> CmdResult<()> {
    let (router, cache, configs) = (router(&state), cache(&state), account_configs(&state)?);
    blocking(move || {
        let ReplyChoice { answer, send, when, as_account } = reply;
        let answer = crate::imip::PartStat::parse(&answer).ok_or_else(|| tr!("Réponse inconnue.").to_string())?;
        let crate::pim::Answered::ByMail { account, raw } =
            crate::pim::answer_event(&cache, &configs, &id, answer, send, as_account.as_deref())?
        else {
            return Ok(());
        };
        let config = router.config(&account).ok_or_else(|| tr!("compte {account} introuvable", account = account))?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let stamp = crate::pim::utc_stamp(i64::try_from(now).unwrap_or(0));
        let reply = crate::imip::reply(&raw, &config.email, &config.display_name, answer, &stamp)?;
        let who = if config.display_name.trim().is_empty() { &config.email } else { &config.display_name };
        let when: String = when.unwrap_or_default().chars().filter(|c| !c.is_control()).take(200).collect();
        let (subject, html) = crate::imip::message(&reply, answer, who, &when);
        let draft = Draft {
            to: vec![reply.organizer.clone()],
            subject,
            html,
            calendar: Some(mail_core::compose::OutgoingCalendar { method: "REPLY".into(), ics: reply.ics }),
            ..Draft::default()
        };
        router.send(&account, &draft, None, &[], None).map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
}

// ------------------------------------------------------------------ actions en attente

/// Rejoue les actions faites hors connexion et reprend les déplacements interrompus.
#[tauri::command]
pub(crate) async fn flush_pending(state: State<'_, AppState>) -> CmdResult<FlushReport> {
    let (router, journal) = (router(&state), Arc::clone(&state.journal));
    blocking(move || Ok(router.flush_pending(&journal))).await
}

/// Messages concernés par des actions en attente du réseau.
#[tauri::command]
pub(crate) async fn pending_count(state: State<'_, AppState>) -> CmdResult<u32> {
    let cache = cache(&state);
    blocking(move || lock_cache(&cache).pending_count()).await
}

// ------------------------------------------------------------------ pièces jointes

/// Crée `nom.pdf`, sinon `nom (1).pdf`, `nom (2).pdf`… : jamais un fichier
/// existant, ni un lien symbolique, même cassé. Création exclusive
/// (`create_new`) : avant, `exists()` répondait « non » pour un lien cassé que
/// l'écriture suivait ensuite, et le fichier pouvait apparaître entre le test
/// et l'écriture (audit S1).
fn create_unique(dir: &Path, name: &str) -> Result<(PathBuf, std::fs::File), String> {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    for n in 0..10_000u32 {
        let path = if n == 0 { dir.join(name) } else { dir.join(format!("{stem} ({n}){ext}")) };
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(tr!("écriture de {name} : {e}", name = path.display(), e = e)),
        }
    }
    let e = std::io::Error::from(std::io::ErrorKind::AlreadyExists);
    Err(tr!("écriture de {name} : {e}", name = dir.join(name).display(), e = e))
}

/// Écrit `data` dans un nouveau fichier de `dir` (voir [`create_unique`]) ; rend son chemin.
fn write_new(dir: &Path, name: &str, data: &[u8]) -> Result<PathBuf, String> {
    let (path, mut file) = create_unique(dir, name)?;
    std::io::Write::write_all(&mut file, data).map_err(|e| tr!("écriture de {name} : {e}", name = path.display(), e = e))?;
    Ok(path)
}

// ------------------------------------------------------------------ import et export (lot E8a)

/// Taille maximale d'un fichier importé (après décodage base64).
const MAX_IMPORT: usize = 200 * 1024 * 1024;

/// Enregistre les messages `ids` dans Téléchargements, un fichier `.eml` par
/// message, nommé d'après son objet ; renvoie les chemins écrits.
#[tauri::command]
pub(crate) async fn export_eml(state: State<'_, AppState>, ids: Vec<MessageId>) -> CmdResult<Vec<String>> {
    let router = router(&state);
    let dir = state.downloads_dir.clone();
    blocking(move || {
        std::fs::create_dir_all(&dir).map_err(|e| tr!("dossier {dir} : {e}", dir = dir.display(), e = e))?;
        let mut paths = Vec::new();
        for id in ids {
            let raw = router.fetch_raw(id).map_err(|e| e.to_string())?;
            let subject = mail_core::compose::header_value(&raw.bytes, "Subject").unwrap_or_default();
            let subject = if subject.trim().is_empty() { tr!("message").to_string() } else { subject };
            let path = write_new(&dir, &attachments::safe_file_name(&format!("{}.eml", subject.trim())), &raw.bytes)?;
            // Message venu d'Internet, comme une pièce jointe enregistrée (audit S3).
            attachments::mark_from_internet(&path);
            paths.push(path.display().to_string());
        }
        Ok(paths)
    })
    .await
}

/// Dossier exporté : chemin du fichier `.mbox` et nombre de messages.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FolderExport {
    path: String,
    count: u32,
}

/// Enregistre tout un dossier dans Téléchargements, au format mbox. Un export
/// interrompu ne laisse pas de fichier incomplet.
#[tauri::command]
pub(crate) async fn export_mbox(state: State<'_, AppState>, folder_id: String) -> CmdResult<FolderExport> {
    let router = router(&state);
    let dir = state.downloads_dir.clone();
    blocking(move || {
        let name = router.folder(&folder_id).map_or_else(|| tr!("dossier").to_string(), |f| f.name);
        std::fs::create_dir_all(&dir).map_err(|e| tr!("dossier {dir} : {e}", dir = dir.display(), e = e))?;
        let (path, file) = create_unique(&dir, &attachments::safe_file_name(&format!("{name}.mbox")))?;
        let mut out = std::io::BufWriter::new(file);
        let written = router.export_folder(&folder_id, &mut out).and_then(|count| {
            std::io::Write::flush(&mut out).map_err(|e| MailError::Backend(e.to_string()))?;
            Ok(count)
        });
        match written {
            Ok(count) => {
                attachments::mark_from_internet(&path);
                Ok(FolderExport { path: path.display().to_string(), count })
            }
            Err(e) => {
                // Fichier écrit par Librix Mail à l'instant, jamais un fichier de l'utilisateur.
                drop(out);
                let _ = std::fs::remove_file(&path);
                Err(e.to_string())
            }
        }
    })
    .await
}

/// En-tête qui porte le dossier cible d'un import, encodé comme une adresse
/// (`encodeURIComponent`) : un nom de dossier n'est pas toujours en ASCII.
const IMPORT_FOLDER_HEADER: &str = "x-librix-folder";

/// Dossier cible et contenu d'une demande d'import (audit P7) : le fichier
/// arrive tel quel, en octets, sans passer par du base64 ni du JSON.
fn import_request(body: &tauri::ipc::InvokeBody, folder: Option<&str>) -> CmdResult<(String, Vec<u8>)> {
    let Some(folder) = folder.map(crate::oauth::url_decode).filter(|f| !f.is_empty()) else {
        return Err(tr!("dossier d'import absent").into());
    };
    let tauri::ipc::InvokeBody::Raw(data) = body else {
        return Err(tr!("fichier d'import attendu en octets").into());
    };
    if data.len() > MAX_IMPORT {
        return Err(tr!("Fichier trop volumineux : {limit} Mo au plus.", limit = MAX_IMPORT / (1024 * 1024)));
    }
    Ok((folder, data.clone()))
}

/// Dépose dans un dossier les messages d'un fichier `.eml` ou `.mbox`, lu par
/// la fenêtre et transmis en octets (audit P7 : plus de base64, qui gardait le
/// fichier trois à quatre fois en mémoire). Le dossier est dans l'en-tête
/// [`IMPORT_FOLDER_HEADER`].
#[tauri::command]
pub(crate) async fn import_messages(
    state: State<'_, AppState>,
    request: tauri::ipc::Request<'_>,
) -> CmdResult<crate::router::ImportReport> {
    let folder = request.headers().get(IMPORT_FOLDER_HEADER).and_then(|v| v.to_str().ok());
    let (folder_id, data) = import_request(request.body(), folder)?;
    let router = router(&state);
    blocking(move || router.import_messages(&folder_id, &data).map_err(|e| e.to_string())).await
}

/// Taille maximale d'un agenda ou d'un carnet importé.
const MAX_PIM_IMPORT: usize = 20 * 1024 * 1024;

/// Enregistre un agenda (`.ics`) ou un carnet (`.vcf`) dans Téléchargements (lot E8b).
#[tauri::command]
pub(crate) async fn export_pim(state: State<'_, AppState>, collection: String) -> CmdResult<FolderExport> {
    let cache = cache(&state);
    let dir = state.downloads_dir.clone();
    blocking(move || {
        let found = lock_cache(&cache).pim_collections()?.into_iter().find(|c| c.url == collection);
        let Some(info) = found else { return Err(tr!("carnet ou agenda introuvable : resynchronisez").into()) };
        let (text, count) = crate::pim::export_collection(&cache, &collection)?;
        let extension = if info.kind == "contacts" { "vcf" } else { "ics" };
        std::fs::create_dir_all(&dir).map_err(|e| tr!("dossier {dir} : {e}", dir = dir.display(), e = e))?;
        let path = write_new(&dir, &attachments::safe_file_name(&format!("{}.{extension}", info.name)), text.as_bytes())?;
        Ok(FolderExport { path: path.display().to_string(), count })
    })
    .await
}

/// Importe un fichier `.ics` dans un agenda, ou `.vcf` dans un carnet, selon la collection (lot E8b).
#[tauri::command]
pub(crate) async fn import_pim(state: State<'_, AppState>, collection: String, content: String) -> CmdResult<crate::router::ImportReport> {
    let (cache, configs) = (cache(&state), account_configs(&state)?);
    blocking(move || {
        if content.len() > MAX_PIM_IMPORT {
            return Err(tr!("Fichier trop volumineux : {limit} Mo au plus.", limit = MAX_PIM_IMPORT / (1024 * 1024)));
        }
        let kind = lock_cache(&cache).pim_collections()?.into_iter().find(|c| c.url == collection).map(|c| c.kind);
        match kind.as_deref() {
            Some("contacts") => crate::pim::import_contacts(&cache, &configs, &collection, &content),
            Some(_) => crate::pim::import_calendar(&cache, &configs, &collection, &content),
            None => Err(tr!("carnet ou agenda introuvable : resynchronisez").into()),
        }
    })
    .await
}

/// Connexions Google / Outlook.com à refaire (bandeau « Reconnecter »).
#[tauri::command]
pub(crate) async fn auth_pending() -> CmdResult<Vec<crate::auth::AuthRequired>> {
    Ok(crate::auth::pending())
}

// ------------------------------------------------------------------ mode portable

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[expect(clippy::struct_excessive_bools, reason = "état indépendant de chaque point, lu tel quel par l'interface")]
pub(crate) struct PortableStatus {
    /// Données à côté de l'exécutable (fichier `portable.txt`).
    pub portable: bool,
    /// Coffre des mots de passe déjà créé (sinon : premier lancement).
    pub has_vault: bool,
    pub unlocked: bool,
    /// Cache local ouvert sans chiffrement : le trousseau du système ne répond pas.
    pub plain_cache: bool,
}

#[tauri::command]
pub(crate) async fn portable_status() -> CmdResult<PortableStatus> {
    Ok(PortableStatus {
        portable: crate::portable::is_portable(),
        has_vault: secrets::vault_exists(),
        unlocked: secrets::vault_unlocked(),
        plain_cache: crate::cache::profile_is_plain(),
    })
}

/// Mode portable : ouvre le coffre (ou le crée), puis charge et démarre les comptes.
#[tauri::command]
pub(crate) async fn portable_unlock(state: State<'_, AppState>, password: String) -> CmdResult<()> {
    if !crate::portable::is_portable() {
        return Ok(());
    }
    let (router, file, watchers) = (router(&state), state.config_file.clone(), Arc::clone(&state.watchers));
    let (configs, background) = (Arc::clone(&state.configs), Arc::clone(&state.background));
    let (cache, journal) = (Arc::clone(&state.cache), Arc::clone(&state.journal));
    blocking(move || {
        // Une seule fois : une seconde demande pendant la première (fenêtre
        // rechargée) trouve le coffre déjà ouvert et ne recharge pas les comptes (C5).
        if !secrets::unlock_vault(&password)? {
            return Ok(());
        }
        // Cache chiffré par une clé du coffre (lot G4b), ouvert avant les comptes :
        // il remplace le cache en mémoire du démarrage, puis le journal des
        // déplacements interrompus est relu dans le vrai cache.
        if let Some(dir) = crate::portable::data_dir() {
            match crate::cache::open_profile(&dir.join("cache.sqlite")) {
                Ok(opened) => *crate::router::lock_cache(&cache) = opened,
                Err(e) => crate::diag::report(&format_args!("{e} ; cache en mémoire pour cette session")),
            }
            let reloaded = crate::journal::load(Arc::clone(&cache));
            *lock(&journal)? = reloaded;
        }
        // Comptes enregistrés : leurs mots de passe viennent maintenant du coffre.
        for config in secrets::load_accounts(&file) {
            router.add_account(config.clone());
            background.add_account(config.clone());
            lock(&watchers)?.start(config);
        }
        *lock(&configs)? = router.configs();
        crate::logfile::accounts(&router.configs());
        Ok(())
    })
    .await
}

/// Mode portable : change le mot de passe maître.
#[tauri::command]
pub(crate) async fn portable_change_password(old: String, new: String) -> CmdResult<()> {
    blocking(move || secrets::change_vault_password(&old, &new)).await
}

/// Langue de l'interface, pour les textes produits par l'application (notifications).
#[tauri::command]
pub(crate) async fn set_language(app: tauri::AppHandle, language: String) -> CmdResult<()> {
    crate::i18n::set_language(&language);
    crate::tray::relabel(&app);
    Ok(())
}

/// Rappel de rendez-vous : notification du bureau. `target` : ce qu'ouvre un
/// clic dessus (lot IF7) ; sans cible, la fenêtre principale.
#[tauri::command]
pub(crate) async fn show_reminder(
    app: tauri::AppHandle,
    summary: String,
    body: String,
    target: Option<crate::idle::Target>,
) -> CmdResult<()> {
    blocking(move || {
        let target = target.unwrap_or(crate::idle::Target::Window);
        crate::idle::desktop_notify(&app, &summary, &body, "appointment-soon", "x-librix.reminder", &target);
        Ok(())
    })
    .await
}

/// Nouveaux messages restés dans une boîte de réception après les règles :
/// notification du bureau (lot B4 ; l'interface l'envoie après le passage des
/// règles, pour ne pas annoncer un message qu'elles mettent à la corbeille).
/// Une notification par compte, qui additionne les messages tant qu'elle
/// reste affichée (lots M1 et P) : `added` messages de plus, `summary` et
/// `body` pour un message seul, `account_name` pour plusieurs. `target` : ce
/// qu'ouvre un clic sur la notification d'un message seul (lot IF7).
#[tauri::command]
pub(crate) async fn notify_new_mail(
    app: tauri::AppHandle,
    account: String,
    added: u32,
    summary: String,
    body: String,
    account_name: String,
    target: crate::idle::Target,
) -> CmdResult<()> {
    blocking(move || {
        let arrivals = crate::idle::Arrivals {
            account: &account,
            added,
            summary: &summary,
            body: &body,
            account_name: &account_name,
            single: &target,
        };
        crate::idle::notify_arrivals(&app, &arrivals);
        Ok(())
    })
    .await
}

/// Messages annoncés d'un compte tous lus, supprimés ou déplacés : sa
/// notification « nouveaux messages » est retirée (lot IF7).
#[tauri::command]
pub(crate) async fn dismiss_new_mail(app: tauri::AppHandle, account: String) -> CmdResult<()> {
    blocking(move || {
        crate::idle::dismiss_arrivals(&app, &account);
        Ok(())
    })
    .await
}

/// Réglage « garder Librix Mail dans la zone de notification » (lot B3).
#[tauri::command]
pub(crate) fn set_keep_in_tray(keep: bool) {
    crate::tray::set_keep(keep);
}

/// Ouvre une adresse web dans le navigateur par défaut (liens de « À propos »).
#[tauri::command]
pub(crate) async fn open_url(url: String) -> CmdResult<()> {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return Err(tr!("adresse non prise en charge").into());
    }
    crate::oauth::open_browser(&url)
}

/// Nouvelle version publiée sur GitHub (lot K1) ; `None` : déjà à jour, ou
/// mises à jour faites par le magasin de logiciels (Flatpak, Snap : lot PK1),
/// sans requête vers GitHub.
#[tauri::command]
pub(crate) async fn check_update() -> CmdResult<Option<crate::update::NewVersion>> {
    if crate::packaging::Packaging::current().is_sandboxed() {
        return Ok(None);
    }
    blocking(|| crate::update::check(env!("CARGO_PKG_VERSION"))).await
}

/// « Rechercher une mise à jour » (Réglages › À propos) : GitHub est
/// interrogé quel que soit le paquet, puisque l'utilisateur le demande (lot
/// RC2). Un Flatpak installé depuis un fichier `.flatpak` n'a pas d'autre
/// moyen d'apprendre qu'une version est sortie.
#[tauri::command]
pub(crate) async fn check_update_now() -> CmdResult<Option<crate::update::NewVersion>> {
    blocking(|| crate::update::check(env!("CARGO_PKG_VERSION"))).await
}

/// Provenance des mises à jour (lot PK1) : `github` (signalées par Librix
/// Mail), `flatpak` ou `snap` (installées par le magasin de logiciels).
#[tauri::command]
pub(crate) fn update_channel() -> &'static str {
    crate::packaging::Packaging::current().update_channel()
}

/// Pièce jointe ouverte avec l'application par défaut, si son type fait partie
/// des types sûrs et que son contenu correspond à son extension (lot 2) ;
/// sinon, l'utilisateur est invité à la télécharger.
#[tauri::command]
pub(crate) async fn open_attachment(state: State<'_, AppState>, id: MessageId, index: u32) -> CmdResult<String> {
    let router = router(&state);
    let dir = state.files_dir.join(format!("{id}-{index}"));
    blocking(move || {
        let a = router.attachment(id, index).map_err(|e| e.to_string())?;
        let name = attachments::safe_file_name(&a.name);
        attachments::check_open(&name, &a.data)?;
        let path = attachments::write_temp(&dir, &name, &a.data)?;
        attachments::open_with_system(path.as_os_str())?;
        Ok(path.display().to_string())
    })
    .await
}

/// Réponse automatique d'absence du compte (lot AB), lue sur son serveur
/// (Sieve). Si le serveur n'en propose pas, Librix Mail répond lui-même (lot
/// AC) : l'état le dit, avec la raison. Un serveur qui répond lui-même
/// retire l'absence de Librix Mail : jamais deux réponses.
#[tauri::command]
pub(crate) async fn absence_get(state: State<'_, AppState>, account_id: String) -> CmdResult<crate::sieve::AbsenceState> {
    let config = router(&state).config(&account_id).ok_or_else(|| tr!("compte {account} introuvable", account = account_id))?;
    let cache = cache(&state);
    blocking(move || {
        let server = server_absence(&config)?;
        if server.available {
            crate::auto_reply::retire(&cache, &account_id)?;
            Ok(server)
        } else {
            crate::auto_reply::state(&cache, &account_id, server.reason)
        }
    })
    .await
}

/// Met en route, modifie ou arrête l'absence du compte (lot AB). `mode` dit
/// que faire d'un autre script actif : rien sans accord (`ask`), prendre sa
/// place (`take-over`), ou déposer le script sans l'activer (`store-only`).
/// Serveur sans répondeur : l'absence est gardée ici, et Librix Mail répond
/// lui-même (lot AC).
#[tauri::command]
pub(crate) async fn absence_set(
    state: State<'_, AppState>,
    account_id: String,
    absence: crate::sieve::Absence,
    mode: crate::sieve::Mode,
) -> CmdResult<crate::sieve::AbsenceState> {
    let config = router(&state).config(&account_id).ok_or_else(|| tr!("compte {account} introuvable", account = account_id))?;
    let cache = cache(&state);
    blocking(move || {
        // Réponse aux seuls contacts : les adresses du carnet, groupes exclus.
        let contacts: Vec<String> = if absence.contacts_only {
            crate::pim::contacts(&cache)?.into_iter().filter(|c| !c.group).flat_map(|c| c.emails).collect()
        } else {
            Vec::new()
        };
        let written = if crate::pim::is_o365(&config) {
            crate::o365_absence::set(crate::pim::google_user(&config), absence.clone())
        } else {
            crate::sieve::set(&config, absence.clone(), mode, &contacts)
        };
        match written {
            Ok(server) => {
                crate::auto_reply::retire(&cache, &account_id)?;
                Ok(server)
            }
            Err(crate::sieve::Problem::Unavailable(reason)) => {
                crate::auto_reply::save(&cache, &account_id, absence, unix_now())?;
                crate::auto_reply::state(&cache, &account_id, reason)
            }
            Err(crate::sieve::Problem::Failed(e)) => Err(e),
        }
    })
    .await
}

/// Absence réglée sur le serveur du compte : par l'API d'Outlook.com (lot
/// AB2), sinon par Sieve (lot AB). Indisponible, avec la raison, si le
/// serveur n'en propose pas ou si l'autorisation manque.
fn server_absence(config: &AccountConfig) -> CmdResult<crate::sieve::AbsenceState> {
    if !crate::pim::is_o365(config) {
        return crate::sieve::get(config);
    }
    match crate::o365_absence::get(crate::pim::google_user(config)) {
        Ok(state) => Ok(state),
        Err(crate::sieve::Problem::Unavailable(reason)) => Ok(crate::sieve::AbsenceState { reason, ..Default::default() }),
        Err(crate::sieve::Problem::Failed(e)) => Err(e),
    }
}

/// Répond aux nouveaux messages `ids` des boîtes de réception pour les
/// comptes dont l'absence est répondue par Librix Mail (lot AC) ; rend le
/// nombre de réponses parties. Appelé après les règles de classement.
#[tauri::command]
pub(crate) async fn absence_answer(state: State<'_, AppState>, ids: Vec<MessageId>) -> CmdResult<u32> {
    let (router, cache) = (router(&state), cache(&state));
    blocking(move || Ok(crate::auto_reply::answer(&router, &cache, &ids, unix_now()))).await
}

/// Relances en cours (lot RL) ; celles qui ont reçu une réponse sont retirées.
#[tauri::command]
pub(crate) async fn follow_ups(state: State<'_, AppState>) -> CmdResult<Vec<crate::follow_up::FollowUp>> {
    let router = router(&state);
    blocking(move || router.follow_ups()).await
}

/// « Me prévenir si pas de réponse » sur des messages envoyés (lot RL) :
/// échéance en secondes Unix, ou `None` pour ne plus les suivre.
#[tauri::command]
pub(crate) async fn follow_up_set(state: State<'_, AppState>, ids: Vec<MessageId>, due: Option<i64>) -> CmdResult<()> {
    let router = router(&state);
    blocking(move || router.set_follow_up(&ids, due)).await
}

/// Ne suit plus un message envoyé (lot RL), même sans sa copie en cache.
#[tauri::command]
pub(crate) async fn follow_up_cancel(state: State<'_, AppState>, account_id: String, message_id: String) -> CmdResult<()> {
    let router = router(&state);
    blocking(move || router.cancel_follow_up(&account_id, &message_id)).await
}

/// Octets d'une pièce jointe pour la fenêtre d'aperçu (lot AP) : seulement
/// ceux de la pièce jointe que la fenêtre `preview-<id>-<index>` a été
/// ouverte pour montrer, et seulement une image ou un PDF reconnus.
#[tauri::command]
pub(crate) async fn preview_attachment(
    state: State<'_, AppState>,
    caller: tauri::WebviewWindow,
    id: MessageId,
    index: u32,
) -> CmdResult<tauri::ipc::Response> {
    if caller.label() != crate::windows::preview_label(id, index) {
        return Err(tr!("Aperçu refusé.").into());
    }
    let router = router(&state);
    blocking(move || {
        let a = router.attachment(id, index).map_err(|e| e.to_string())?;
        attachments::check_preview(&attachments::safe_file_name(&a.name), &a.data)?;
        Ok(tauri::ipc::Response::new(a.data))
    })
    .await
}

/// Pièces jointes écrites par « Enregistrer sous… », et celles qui ne l'ont pas été.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SavedAttachments {
    saved: Vec<String>,
    failed: Vec<SaveFailure>,
}

#[derive(Serialize)]
pub(crate) struct SaveFailure {
    index: u32,
    error: String,
}

/// « Enregistrer sous… » : une pièce jointe, à l'endroit et sous le nom choisis
/// dans la boîte de dialogue du système ; plusieurs, dans le dossier choisi,
/// chacune sous son nom (sans écraser un fichier déjà là). La boîte s'ouvre sur
/// Téléchargements. `None` : boîte fermée sans choix.
///
/// La boîte est ouverte ici, pas par l'interface : celle-ci n'a aucun accès au
/// plugin de dialogue ni au disque, elle ne fait que nommer les pièces. Sous
/// Linux, c'est celle du portail du bureau, qui voit tout le dossier personnel
/// dans le Flatpak et le Snap.
#[tauri::command]
pub(crate) async fn save_attachment(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    id: MessageId,
    indexes: Vec<u32>,
) -> CmdResult<Option<SavedAttachments>> {
    use tauri_plugin_dialog::DialogExt;
    if indexes.is_empty() {
        return Ok(None);
    }
    let router = router(&state);
    let dir = state.downloads_dir.clone();
    blocking(move || {
        let dialog = window.dialog().file().set_parent(&window);
        // Le dossier de départ est une suggestion : absent, la boîte en prend un autre.
        let dialog = if dir.is_dir() { dialog.set_directory(&dir) } else { dialog };
        let chosen_path = |picked: Option<tauri_plugin_dialog::FilePath>| {
            picked.map(|p| p.into_path().map_err(|e| tr!("chemin invalide : {e}", e = e))).transpose()
        };
        if let [index] = indexes[..] {
            let a = router.attachment(id, index).map_err(|e| e.to_string())?;
            let name = attachments::safe_file_name(&a.name);
            let Some(path) = chosen_path(dialog.set_file_name(&name).blocking_save_file())? else {
                return Ok(None);
            };
            // Fichier désigné dans la boîte, qui a déjà demandé s'il fallait le remplacer.
            std::fs::write(&path, &a.data).map_err(|e| tr!("écriture de {name} : {e}", name = path.display(), e = e))?;
            attachments::mark_from_internet(&path);
            return Ok(Some(SavedAttachments { saved: vec![path.display().to_string()], failed: Vec::new() }));
        }
        let Some(folder) = chosen_path(dialog.blocking_pick_folder())? else {
            return Ok(None);
        };
        let mut result = SavedAttachments { saved: Vec::new(), failed: Vec::new() };
        for index in indexes {
            let written = router
                .attachment(id, index)
                .map_err(|e| e.to_string())
                .and_then(|a| write_new(&folder, &attachments::safe_file_name(&a.name), &a.data));
            match written {
                Ok(path) => {
                    attachments::mark_from_internet(&path);
                    result.saved.push(path.display().to_string());
                }
                Err(error) => result.failed.push(SaveFailure { index, error }),
            }
        }
        Ok(Some(result))
    })
    .await
}

// ------------------------------------------------------------------ comptes

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CheckResult {
    ok: bool,
    message: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TestReport {
    imap: CheckResult,
    smtp: CheckResult,
}

fn check_imap(cfg: &AccountConfig) -> CheckResult {
    match transport::open_imap(&cfg.imap) {
        Ok((mut session, security)) => {
            let folders = session.list().map_or(0, |l| l.len());
            let _ = session.logout();
            CheckResult {
                ok: true,
                message: if folders > 1 {
                    tr!("Connecté ({security}), {n} dossiers", security = transport::security_label(security), n = folders)
                } else {
                    tr!("Connecté ({security}), {n} dossier", security = transport::security_label(security), n = folders)
                },
            }
        }
        Err(message) => CheckResult { ok: false, message },
    }
}

fn check_smtp(cfg: &AccountConfig) -> CheckResult {
    let smtp = cfg.effective_smtp();
    match transport::check_smtp(&smtp) {
        Ok(security) => CheckResult { ok: true, message: tr!("Authentifié ({security})", security = transport::security_label(security)) },
        // Envoi SMTP coupé par Outlook.com : l'envoi passe par l'API, s'il est autorisé.
        Err(e) if transport::smtp_disabled_by_service(&smtp, &e) => match crate::oauth::send_token(smtp.username.trim()) {
            Ok(_) => CheckResult {
                ok: true,
                message: tr!("Envoi SMTP désactivé par Outlook.com pour cette boîte : les messages partent par l'API d'Outlook.com.")
                    .into(),
            },
            Err(message) => CheckResult { ok: false, message },
        },
        Err(message) => CheckResult { ok: false, message },
    }
}

/// En modification, un mot de passe laissé vide signifie « inchangé ».
fn keep_passwords(configs: &Mutex<Vec<AccountConfig>>, config: &mut AccountConfig) -> CmdResult<()> {
    if config.id.is_empty() {
        return Ok(());
    }
    let existing = lock(configs)?.iter().find(|c| c.id == config.id).cloned();
    match existing {
        Some(existing) => {
            keep_dav_site(&existing, config);
            reuse_passwords(&existing, config)
        }
        None => Ok(()),
    }
}

/// Réponse sur le site de l'agenda (audit S17) gardée quand la fiche revient
/// sans elle (formulaire de l'interface), si l'adresse et les serveurs
/// d'agenda n'ont pas changé ; sinon, la question sera posée de nouveau.
fn keep_dav_site(existing: &AccountConfig, config: &mut AccountConfig) {
    let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
    if config.dav_site.is_empty()
        && same(&existing.email, &config.email)
        && same(&existing.dav_url, &config.dav_url)
        && same(&existing.card_url, &config.card_url)
    {
        config.dav_site.clone_from(&existing.dav_site);
    }
}

/// Reprend les mots de passe enregistrés laissés vides, seulement si le serveur
/// qui les recevra est inchangé (hôte, port, identifiant). Sinon, un formulaire
/// modifié (ou une fenêtre compromise) pourrait les envoyer à un autre serveur.
fn reuse_passwords(existing: &AccountConfig, config: &mut AccountConfig) -> CmdResult<()> {
    let changed = |proto: &str| tr!("Le serveur ou l'identifiant {proto} a changé : saisissez à nouveau le mot de passe.", proto = proto);
    if config.imap.password.is_empty() && !existing.imap.password.is_empty() {
        // Avec « mêmes identifiants », le mot de passe IMAP part aussi au serveur SMTP.
        let smtp_ok = !config.smtp_same_credentials || same_server(&existing.effective_smtp(), &config.effective_smtp());
        if !same_server(&existing.imap, &config.imap) {
            return Err(changed("IMAP"));
        }
        if !smtp_ok {
            return Err(changed("SMTP"));
        }
        // Il part aussi aux serveurs d'agenda et de contacts (audit S17).
        if !config.same_password_destinations(existing) {
            return Err(tr!("L'adresse e-mail ou celle de l'agenda ou des contacts a changé : saisissez à nouveau le mot de passe.").into());
        }
        config.imap.password.clone_from(&existing.imap.password);
    }
    if !config.smtp_same_credentials && config.smtp.password.is_empty() && !existing.smtp.password.is_empty() {
        if !same_server(&existing.smtp, &config.smtp) {
            return Err(changed("SMTP"));
        }
        config.smtp.password.clone_from(&existing.smtp.password);
    }
    Ok(())
}

/// Réglages d'un compte trouvés d'après son adresse (lot I1), sans mot de passe.
#[tauri::command]
pub(crate) async fn detect_account(email: String) -> CmdResult<crate::autoconfig::Detected> {
    blocking(move || crate::autoconfig::detect(&email)).await
}

/// Empreinte du certificat de Proton Mail Bridge sur cet ordinateur (lot I3), à
/// montrer à l'utilisateur avant de l'épingler dans le compte.
#[tauri::command]
pub(crate) async fn bridge_certificate(port: u16, security: config::Security) -> CmdResult<String> {
    blocking(move || transport::bridge_fingerprint(port, security)).await
}

/// Bouton « Tester les paramètres du compte ».
#[tauri::command]
pub(crate) async fn test_account(state: State<'_, AppState>, mut config: AccountConfig) -> CmdResult<TestReport> {
    let configs = Arc::clone(&state.configs);
    blocking(move || {
        keep_passwords(&configs, &mut config)?;
        config.validate()?;
        Ok(TestReport { imap: check_imap(&config), smtp: check_smtp(&config) })
    })
    .await
}

/// Identifiant d'un nouveau compte (`imap<millisecondes>`), absent de `taken`.
fn new_account_id(taken: &[String]) -> String {
    let mut millis = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    loop {
        let id = format!("imap{millis}");
        if !taken.contains(&id) {
            return id;
        }
        millis += 1;
    }
}

/// Enregistre les modifications d'un compte existant, après vérification IMAP.
#[tauri::command]
pub(crate) async fn update_account(state: State<'_, AppState>, mut config: AccountConfig) -> CmdResult<Account> {
    let (router, file, watchers) = (router(&state), state.config_file.clone(), Arc::clone(&state.watchers));
    let (configs, background) = (Arc::clone(&state.configs), Arc::clone(&state.background));
    let what = format!("modification du compte {}", config.id);
    let result = blocking(move || {
        keep_passwords(&configs, &mut config)?;
        config.validate()?;
        let imap = check_imap(&config);
        if !imap.ok {
            return Err(imap.message);
        }
        let r = &router;
        if r.config(&config.id).is_none() {
            return Err(tr!("Compte introuvable").into());
        }
        let all: Vec<AccountConfig> = r.configs().into_iter().map(|c| if c.id == config.id { config.clone() } else { c }).collect();
        secrets::store_account(&config)?;
        config::save(&file, &all)?;
        r.update_account(config.clone());
        *lock(&configs)? = r.configs();
        background.update_account(config.clone());
        lock(&watchers)?.start(config.clone());
        Ok(Account { id: config.id, name: config.name, email: config.email, color: config.color })
    })
    .await;
    logged(&what, result)
}

/// Réponse à « Agenda trouvé sur `site` : utiliser le mot de passe du compte ? »
/// (audit S17), gardée dans le compte : la question n'est plus posée.
#[tauri::command]
pub(crate) async fn answer_dav_site(state: State<'_, AppState>, account_id: String, site: String, accept: bool) -> CmdResult<()> {
    let (router, file) = (router(&state), state.config_file.clone());
    let (configs, background) = (Arc::clone(&state.configs), Arc::clone(&state.background));
    blocking(move || {
        let site = site.trim().to_ascii_lowercase();
        if site.is_empty() || site.len() > 253 || !site.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')) {
            return Err(tr!("Site invalide : {site}", site = site));
        }
        let Some(mut config) = router.config(&account_id) else { return Err(tr!("Compte introuvable").into()) };
        config.dav_site = format!("{}{site}", if accept { '+' } else { '-' });
        let all: Vec<AccountConfig> = router.configs().into_iter().map(|c| if c.id == config.id { config.clone() } else { c }).collect();
        config::save(&file, &all)?;
        router.update_account(config.clone());
        *lock(&configs)? = router.configs();
        background.update_account(config);
        Ok(())
    })
    .await
}

/// Ajoute un compte après avoir vérifié la connexion IMAP.
#[tauri::command]
pub(crate) async fn add_account(state: State<'_, AppState>, mut config: AccountConfig) -> CmdResult<Account> {
    config.validate()?;
    let (router, file, watchers) = (router(&state), state.config_file.clone(), Arc::clone(&state.watchers));
    let (configs, background) = (Arc::clone(&state.configs), Arc::clone(&state.background));
    let what = format!("ajout du compte {}", config.email);
    let result = blocking(move || {
        // Identifiant toujours choisi ici, libre : celui d'un autre compte
        // écraserait son mot de passe dans le trousseau (audit S14).
        let taken: Vec<String> = router.configs().into_iter().map(|c| c.id).collect();
        config.id = new_account_id(&taken);
        let imap = check_imap(&config);
        if !imap.ok {
            return Err(imap.message);
        }
        secrets::store_account(&config)?;
        let r = &router;
        let mut all = r.configs();
        all.push(config.clone());
        config::save(&file, &all)?;
        r.add_account(config.clone());
        *lock(&configs)? = r.configs();
        background.add_account(config.clone());
        lock(&watchers)?.start(config.clone());
        Ok(Account { id: config.id, name: config.name, email: config.email, color: config.color })
    })
    .await;
    logged(&what, result)
}

// ------------------------------------------------------------------ hors connexion et images

/// Une étape du téléchargement pour la lecture hors connexion (voir `Router::prefetch_step`).
#[tauri::command]
pub(crate) async fn prefetch_step(state: State<'_, AppState>, resync: bool) -> CmdResult<PrefetchReport> {
    // Routeur d'arrière-plan, avec ses propres connexions : les actions de
    // l'utilisateur n'attendent jamais la fin d'un téléchargement.
    let background = Arc::clone(&state.background);
    blocking(move || background.prefetch_step(resync).map_err(|e| e.to_string())).await
}

/// « Afficher les images » : télécharge les images distantes, les intègre au
/// message en cache et s'en souvient (affichage direct, même hors connexion).
#[tauri::command]
pub(crate) async fn show_images(state: State<'_, AppState>, id: MessageId) -> CmdResult<Message> {
    let cache = cache(&state);
    blocking(move || {
        let message = lock_cache(&cache).message(id)?.ok_or(tr!("Message absent du cache : rouvrez-le."))?;
        // Message chiffré (lot D3a) : ses images, intégrées au corps en cache, y
        // laisseraient son contenu en clair.
        if message.signature == crate::cache::ENCRYPTED {
            return Err(tr!("Les images distantes d'un message chiffré ne sont pas chargées.").into());
        }
        // Téléchargement sans verrou : l'interface reste disponible.
        let (html, _) = crate::images::inline_remote(&message.body_html);
        let mut c = lock_cache(&cache);
        c.allow_images(id, &html)?;
        let message = c.message(id)?.ok_or_else(|| tr!("Message absent du cache").to_string())?;
        Ok(prepare_body(message))
    })
    .await
}

/// Signature S/MIME examinée de nouveau (lot D1) : « Vérifier de nouveau »,
/// ou premier examen d'un message gardé avant le lot D1.
#[tauri::command]
pub(crate) async fn check_signature(state: State<'_, AppState>, id: MessageId) -> CmdResult<Message> {
    let (router, cache) = (router(&state), cache(&state));
    blocking(move || {
        router.check_signature(id).map_err(|e| e.to_string())?;
        let message = lock_cache(&cache).message(id)?.ok_or_else(|| tr!("Message absent du cache").to_string())?;
        Ok(prepare_body(router.open(id, message)))
    })
    .await
}

// ------------------------------------------------------------------ dossiers

/// Crée un dossier ou un sous-dossier, puis renvoie l'arborescence à jour.
#[tauri::command]
pub(crate) async fn create_folder(
    state: State<'_, AppState>,
    account_id: String,
    parent_id: Option<String>,
    name: String,
) -> CmdResult<FolderListing> {
    let (router, cache) = (router(&state), cache(&state));
    let what = format!("création du dossier « {name} » ({account_id})");
    let result = blocking(move || {
        let parent = match parent_id.as_deref() {
            Some(id) => Some(split_folder(id)?.1.to_string()),
            None => None,
        };
        let r = &router;
        r.create_folder(&account_id, parent.as_deref(), &name).map_err(|e| e.to_string())?;
        let errors = r.refresh_folders();
        Ok(FolderListing { folders: lock_cache(&cache).all_folders()?, errors })
    })
    .await;
    logged(&what, result)
}

#[tauri::command]
pub(crate) async fn delete_folder(state: State<'_, AppState>, folder_id: String) -> CmdResult<FolderListing> {
    let (router, cache) = (router(&state), cache(&state));
    let what = format!("suppression du dossier {folder_id}");
    let result = blocking(move || {
        let r = &router;
        r.delete_folder(&folder_id).map_err(|e| e.to_string())?;
        let errors = r.refresh_folders();
        Ok(FolderListing { folders: lock_cache(&cache).all_folders()?, errors })
    })
    .await;
    logged(&what, result)
}

/// Renomme un dossier personnel, puis renvoie l'arborescence à jour.
#[tauri::command]
pub(crate) async fn rename_folder(state: State<'_, AppState>, folder_id: String, name: String) -> CmdResult<FolderListing> {
    let (router, cache) = (router(&state), cache(&state));
    let what = format!("renommage du dossier {folder_id} en « {name} »");
    let result = blocking(move || {
        let r = &router;
        r.rename_folder(&folder_id, &name).map_err(|e| e.to_string())?;
        let errors = r.refresh_folders();
        Ok(FolderListing { folders: lock_cache(&cache).all_folders()?, errors })
    })
    .await;
    logged(&what, result)
}

/// Déplace un dossier personnel dans un autre (`parent_id`) ou au premier niveau (`None`).
#[tauri::command]
pub(crate) async fn move_folder(state: State<'_, AppState>, folder_id: String, parent_id: Option<String>) -> CmdResult<FolderListing> {
    let (router, cache) = (router(&state), cache(&state));
    blocking(move || {
        let parent = match parent_id.as_deref() {
            Some(id) => {
                let (account, path) = split_folder(id)?;
                if !folder_id.starts_with(&format!("{account}:")) {
                    return Err(tr!("Un dossier ne peut être déplacé que dans son propre compte.").into());
                }
                Some(path.to_string())
            }
            None => None,
        };
        let r = &router;
        r.move_folder(&folder_id, parent.as_deref()).map_err(|e| e.to_string())?;
        let errors = r.refresh_folders();
        Ok(FolderListing { folders: lock_cache(&cache).all_folders()?, errors })
    })
    .await
}

/// Vide la corbeille ou le courrier indésirable ; renvoie le nombre de messages supprimés.
#[tauri::command]
pub(crate) async fn empty_folder(state: State<'_, AppState>, folder_id: String) -> CmdResult<u32> {
    let router = router(&state);
    let what = format!("vidage du dossier {folder_id}");
    let result = blocking(move || router.empty_folder(&folder_id).map_err(|e| e.to_string())).await;
    logged(&what, result)
}

/// Remet des messages d'« Éléments supprimés » dans leur dossier d'origine,
/// ou dans la boîte de réception de leur compte quand il n'est pas connu.
#[tauri::command]
pub(crate) async fn restore_messages(state: State<'_, AppState>, ids: Vec<MessageId>) -> CmdResult<RestoreReport> {
    let (router, journal) = (router(&state), Arc::clone(&state.journal));
    blocking(move || router.restore(&journal, &ids).map_err(|e| e.to_string())).await
}

/// Supprime définitivement des messages de la corbeille ou du courrier indésirable.
#[tauri::command]
pub(crate) async fn delete_forever(state: State<'_, AppState>, ids: Vec<MessageId>) -> CmdResult<u32> {
    let router = router(&state);
    blocking(move || router.delete_forever(&ids).map_err(|e| e.to_string())).await
}

/// Ouvre la connexion Outlook.com dans le navigateur ; attend le retour (5 min au plus).
#[tauri::command]
pub(crate) async fn oauth_sign_in(email: String, client_id: String) -> CmdResult<crate::oauth::SignInReport> {
    blocking(move || {
        let report = crate::oauth::sign_in(&client_id, &email)?;
        crate::auth::signed_in("o365", &email);
        Ok(report)
    })
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OAuthStatus {
    /// Jeton de renouvellement présent dans le trousseau.
    signed_in: bool,
    /// Un ID d'application est déjà enregistré (inutile de le ressaisir).
    has_client_id: bool,
    /// Cet ID (lot MS2 : montré abrégé, il n'a rien de secret), vide s'il n'y en a pas.
    client_id: String,
    /// Sa provenance : celui du compte, ou le dernier utilisé proposé.
    client_origin: Option<crate::oauth::ClientOrigin>,
}

fn oauth_status_of(email: &str) -> OAuthStatus {
    let client = crate::oauth::client_id_for(email);
    OAuthStatus {
        signed_in: crate::oauth::is_signed_in(email),
        has_client_id: client.is_some(),
        client_origin: client.as_ref().map(|(_, origin)| *origin),
        client_id: client.map_or_default(|(id, _)| id),
    }
}

#[tauri::command]
pub(crate) async fn oauth_status(email: String) -> CmdResult<OAuthStatus> {
    blocking(move || Ok(oauth_status_of(&email))).await
}

/// Oublie l'ID d'application Outlook.com proposé aux nouveaux comptes (lot
/// MS2) ; rend l'état de connexion de `email`, qui garde le sien s'il est
/// connecté.
#[tauri::command]
pub(crate) async fn oauth_forget_client_id(email: String) -> CmdResult<OAuthStatus> {
    blocking(move || {
        crate::oauth::forget_client_id()?;
        Ok(oauth_status_of(&email))
    })
    .await
}

/// Relie l'agenda et les contacts Google d'un compte Gmail (navigateur, 5 min au plus).
/// ID et secret vides : l'application Google déjà rangée dans le trousseau.
#[tauri::command]
pub(crate) async fn google_sign_in(email: String, client_id: String, client_secret: String, mail: bool) -> CmdResult<()> {
    blocking(move || {
        crate::google::sign_in(&email, &client_id, &client_secret, mail)?;
        crate::auth::signed_in("google", &email);
        Ok(())
    })
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GoogleStatus {
    signed_in: bool,
    /// ID client et secret déjà enregistrés (jamais renvoyés).
    has_client: bool,
}

#[tauri::command]
pub(crate) async fn google_status(email: String) -> CmdResult<GoogleStatus> {
    blocking(move || Ok(GoogleStatus { signed_in: crate::google::is_signed_in(&email), has_client: crate::google::has_client() })).await
}

/// Déconnecte l'agenda Google et retire ses données du cache.
#[tauri::command]
pub(crate) async fn google_sign_out(state: State<'_, AppState>, account_id: String, email: String) -> CmdResult<()> {
    let cache = Arc::clone(&state.cache);
    blocking(move || {
        crate::google::forget(&email)?;
        crate::pim::forget_account(&cache, &account_id)
    })
    .await
}

/// Outlook.com : autorise l'agenda et les contacts dans le navigateur.
#[tauri::command]
pub(crate) async fn o365_sign_in(email: String) -> CmdResult<()> {
    blocking(move || {
        crate::o365::sign_in(&email)?;
        // Reconnecté : plus de bandeau « Reconnecter » pour cette adresse (A3).
        crate::auth::signed_in("o365", &email);
        Ok(())
    })
    .await
}

#[tauri::command]
pub(crate) async fn o365_status(email: String) -> CmdResult<bool> {
    blocking(move || Ok(crate::o365::is_signed_in(&email))).await
}

/// Déconnecte l'agenda et les contacts Outlook.com et retire leurs données du cache.
#[tauri::command]
pub(crate) async fn o365_sign_out(state: State<'_, AppState>, account_id: String, email: String) -> CmdResult<()> {
    let cache = Arc::clone(&state.cache);
    blocking(move || {
        crate::o365::forget(&email)?;
        crate::pim::forget_account(&cache, &account_id)
    })
    .await
}

/// Pastille sur l'icône de Librix Mail dans la barre des tâches de Windows
/// quand des messages restent non lus dans les boîtes de réception (lot RC2,
/// demande de Fabrice du 12 décembre 2026 avec les notifications de la
/// version portable). Ailleurs, rien pour l'instant : le compteur du lanceur
/// sous Linux reste prévu au lot BD.
#[tauri::command]
#[cfg_attr(windows, expect(clippy::needless_pass_by_value, reason = "Tauri ne passe AppHandle aux commandes que par valeur"))]
pub(crate) fn set_unread_badge(app: tauri::AppHandle, count: u32) {
    #[cfg(windows)]
    {
        use tauri::Manager as _;
        let Some(window) = app.get_webview_window(crate::windows::MAIN) else { return };
        if let Err(e) = window.set_overlay_icon((count > 0).then(badge_image)) {
            crate::diag::report(&format_args!("pastille de la barre des tâches impossible : {e}"));
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (app, count);
    }
}

/// Pastille rouge cerclée de blanc, 32 × 32 pixels.
#[cfg(windows)]
fn badge_image() -> tauri::image::Image<'static> {
    const SIZE: u16 = 32;
    let center = f32::from(SIZE - 1) / 2.0;
    let radius = f32::from(SIZE) / 2.0;
    let mut rgba = Vec::with_capacity(usize::from(SIZE) * usize::from(SIZE) * 4);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let distance = (f32::from(x) - center).hypot(f32::from(y) - center);
            let pixel: [u8; 4] = if distance <= radius - 3.0 {
                [196, 43, 28, 255]
            } else if distance <= radius - 0.5 {
                [255, 255, 255, 255]
            } else {
                [0, 0, 0, 0]
            };
            rgba.extend_from_slice(&pixel);
        }
    }
    tauri::image::Image::new_owned(rgba, u32::from(SIZE), u32::from(SIZE))
}

/// Erreur montrée par l'interface (avis « Erreur ») : notée aussi au journal
/// (lot RC2), pour qu'elle reste lisible après coup.
#[tauri::command]
#[expect(clippy::needless_pass_by_value, reason = "Tauri ne passe les arguments aux commandes que par valeur")]
pub(crate) fn log_ui_error(text: String) {
    crate::diag::report(&format_args!("interface : {text}"));
}

/// État du journal sur disque (lot RC2), pour Réglages › À propos.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LogStatus {
    /// Dossier du journal, s'il a pu être ouvert.
    dir: Option<String>,
    /// Mode détaillé actif (coupé de lui-même au bout de 24 heures).
    detailed: bool,
}

#[tauri::command]
pub(crate) fn log_status() -> LogStatus {
    LogStatus { dir: crate::logfile::dir().map(|d| d.display().to_string()), detailed: crate::logfile::detailed() }
}

/// Ouvre le dossier du journal dans le gestionnaire de fichiers.
#[tauri::command]
pub(crate) fn log_open_folder() -> CmdResult<()> {
    let dir = crate::logfile::dir().ok_or_else(|| tr!("Journal indisponible").to_string())?;
    opener::open(dir).map_err(|e| tr!("impossible d'ouvrir le dossier : {e}", e = e))
}

/// Fin du journal, pour « Copier le journal ».
#[tauri::command]
pub(crate) async fn log_text() -> CmdResult<String> {
    blocking(|| Ok(crate::logfile::tail())).await
}

/// Active (pour 24 heures) ou coupe le journal détaillé.
#[tauri::command]
pub(crate) fn log_set_detailed(on: bool) {
    crate::logfile::set_detailed(on);
}

/// Nouvel ordre des comptes, choisi dans les réglages (lot RC1) : enregistré
/// dans `accounts.json`, puis appliqué à la barre latérale et aux dossiers.
#[tauri::command]
pub(crate) async fn reorder_accounts(state: State<'_, AppState>, ids: Vec<String>) -> CmdResult<()> {
    let (router, file, configs) = (router(&state), state.config_file.clone(), Arc::clone(&state.configs));
    blocking(move || {
        let r = &router;
        let ordered = config::reorder(r.configs(), &ids)?;
        config::save(&file, &ordered)?;
        if !r.reorder_accounts(&ids) {
            return Err(tr!("Ordre des comptes invalide").into());
        }
        *lock(&configs)? = r.configs();
        Ok(())
    })
    .await
}

#[tauri::command]
pub(crate) async fn remove_account(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let (router, file, watchers) = (router(&state), state.config_file.clone(), Arc::clone(&state.watchers));
    let (configs, background) = (Arc::clone(&state.configs), Arc::clone(&state.background));
    let what = format!("retrait du compte {id}");
    let result = blocking(move || {
        let r = &router;
        if let Some(c) = r.config(&id).filter(|c| c.imap.auth == config::AuthMethod::OAuth2) {
            if let Err(e) = crate::oauth::forget(&c.imap.username) {
                crate::diag::report(&e);
            }
            if let Err(e) = crate::o365::forget(&c.imap.username) {
                crate::diag::report(&e);
            }
        }
        if let Some(c) = r.config(&id).filter(|c| crate::google::is_google_host(&c.imap.host)) {
            if let Err(e) = crate::google::forget(crate::pim::google_user(&c)) {
                crate::diag::report(&e);
            }
        }
        let remaining: Vec<AccountConfig> = r.configs().into_iter().filter(|c| c.id != id).collect();
        config::save(&file, &remaining)?;
        r.remove_account(&id);
        *lock(&configs)? = r.configs();
        background.remove_account(&id);
        lock(&watchers)?.stop(&id);
        // Le compte est retiré même si le trousseau refuse ; on le signale.
        if let Err(e) = secrets::delete_account(&id) {
            crate::diag::report(&e);
        }
        if let Err(e) = crate::smime::forget(&id) {
            crate::diag::report(&e);
        }
        Ok(())
    })
    .await;
    logged(&what, result)
}

// ------------------------------------------------------------------ certificats S/MIME (lot D2)

/// Taille d'un fichier PKCS #12 encodé en base64, acceptée au plus.
const MAX_PKCS12_BASE64: usize = librix_smime::MAX_PKCS12_BYTES / 3 * 4 + 4;

/// Certificat de signature d'un compte, s'il en a un.
#[tauri::command]
pub(crate) async fn smime_identity(account_id: String) -> CmdResult<Option<crate::smime::IdentityInfo>> {
    blocking(move || Ok(crate::smime::identity_info(&account_id))).await
}

/// Importe le certificat et la clé d'un compte depuis un fichier PKCS #12
/// (`.p12`, `.pfx`) donné en base64.
#[tauri::command]
pub(crate) async fn smime_import(
    state: State<'_, AppState>,
    account_id: String,
    data: String,
    password: String,
) -> CmdResult<crate::smime::IdentityInfo> {
    let router = router(&state);
    blocking(move || {
        let config = router.config(&account_id).ok_or(tr!("Compte introuvable"))?;
        if data.len() > MAX_PKCS12_BASE64 {
            return Err(tr!("Fichier trop volumineux pour un certificat.").into());
        }
        let bytes = mail_core::compose::base64_decode(&data).map_err(|_| tr!("Fichier illisible, ou mot de passe incorrect."))?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        crate::smime::import(&config, &bytes, &password, i64::try_from(now).unwrap_or(i64::MAX))
    })
    .await
}

/// Retire le certificat et la clé de signature d'un compte.
#[tauri::command]
pub(crate) async fn smime_remove(account_id: String) -> CmdResult<()> {
    blocking(move || crate::smime::forget(&account_id)).await
}

/// « Signer tous les messages » d'un compte.
#[tauri::command]
pub(crate) async fn smime_sign_by_default(account_id: String, on: bool) -> CmdResult<()> {
    blocking(move || crate::smime::set_sign_by_default(&account_id, on)).await
}

/// Comptes qui peuvent signer (fenêtre de rédaction).
#[tauri::command]
pub(crate) async fn smime_signers(state: State<'_, AppState>) -> CmdResult<Vec<crate::smime::SigningAccount>> {
    let router = router(&state);
    blocking(move || Ok(crate::smime::signers(&router.configs()))).await
}

/// Destinataires d'un message à chiffrer : sans certificat (envoi refusé), ou
/// avec un certificat d'autorité inconnue (lots D3b et D4 ; fenêtre de rédaction).
#[tauri::command]
pub(crate) async fn smime_missing(addresses: Vec<String>) -> CmdResult<crate::smime::RecipientCheck> {
    blocking(move || {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        Ok(crate::smime::check_recipients(&addresses, i64::try_from(now).unwrap_or(i64::MAX)))
    })
    .await
}

/// Certificats des correspondants, gardés sur leurs messages signés (lot D3b).
#[tauri::command]
pub(crate) async fn smime_correspondents() -> CmdResult<Vec<crate::smime::CorrespondentInfo>> {
    blocking(|| Ok(crate::smime::correspondents())).await
}

/// Règle le chiffrement des messages à un correspondant (lot GC) :
/// automatique, AES-GCM ou AES-CBC.
#[tauri::command]
pub(crate) async fn smime_set_cipher(address: String, cipher: crate::smime::CipherChoice) -> CmdResult<()> {
    blocking(move || crate::smime::set_cipher(&address, cipher)).await
}

/// Oublie le certificat d'un correspondant.
#[tauri::command]
pub(crate) async fn smime_forget_correspondent(address: String) -> CmdResult<()> {
    blocking(move || crate::smime::forget_correspondent(&address)).await
}

// ------------------------------------------------------------------ sauvegarde

/// Exporte la configuration complète dans un fichier chiffré (dossier Téléchargements).
/// `settings` : réglages de l'interface, objet JSON `{ "clé": "valeur" }`.
#[tauri::command]
pub(crate) async fn export_backup(state: State<'_, AppState>, password: String, settings: String) -> CmdResult<ExportResult> {
    let (configs, cache, dir) = (Arc::clone(&state.configs), cache(&state), state.downloads_dir.clone());
    let what = String::from("sauvegarde exportée");
    let result = blocking(move || {
        let list = lock(&configs)?.clone();
        let (path, missing) = crate::backup::export(&list, &cache, crate::backup::parse_settings(&settings), &password, &dir)?;
        Ok(ExportResult { path: path.display().to_string(), missing })
    })
    .await;
    logged(&what, result)
}

/// Sauvegarde écrite : son chemin, et les comptes dont le mot de passe manque.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExportResult {
    path: String,
    missing: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BackupAccount {
    name: String,
    email: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BackupInfo {
    /// Date de la sauvegarde (secondes depuis 1970).
    created: i64,
    accounts: Vec<BackupAccount>,
    /// Contacts et rendez-vous « Sur cet ordinateur ».
    local_items: u32,
    /// Règles de tri reprises (audit S16) : une règle peut supprimer du courrier.
    rules: u32,
}

/// Contenu d'une sauvegarde, avant de l'importer (vérifie aussi le mot de passe).
#[tauri::command]
pub(crate) async fn inspect_backup(content: String, password: String) -> CmdResult<BackupInfo> {
    blocking(move || {
        let p = crate::backup::read(&content, &password)?;
        Ok(BackupInfo {
            created: p.snapshot.created,
            accounts: p.accounts.iter().map(|c| BackupAccount { name: c.name.clone(), email: c.email.clone() }).collect(),
            local_items: u32::try_from(p.snapshot.local.len()).unwrap_or(u32::MAX),
            rules: u32::try_from(crate::backup::rule_count(&p.snapshot)).unwrap_or(u32::MAX),
        })
    })
    .await
}

/// Remplace la configuration par celle de la sauvegarde ; renvoie les réglages
/// de l'interface à remettre en place avant le redémarrage.
#[tauri::command]
pub(crate) async fn import_backup(state: State<'_, AppState>, content: String, password: String) -> CmdResult<String> {
    let (configs, cache, file) = (Arc::clone(&state.configs), cache(&state), state.config_file.clone());
    let what = String::from("sauvegarde importée");
    let result = blocking(move || {
        let preview = crate::backup::read(&content, &password)?;
        let current = lock(&configs)?.clone();
        crate::backup::apply(&preview, &current, &file, &cache)?;
        Ok(crate::backup::settings_json(&preview.snapshot.settings))
    })
    .await;
    logged(&what, result)
}

/// Redémarre l'application (après un import).
#[tauri::command]
#[expect(clippy::needless_pass_by_value, reason = "Tauri ne passe AppHandle aux commandes que par valeur")]
pub(crate) fn restart_app(app: tauri::AppHandle) {
    app.restart();
}

/// Comptes configurés, sans les mots de passe.
#[tauri::command]
pub(crate) async fn list_account_configs(state: State<'_, AppState>) -> CmdResult<Vec<AccountConfig>> {
    // Copie des réglages : jamais bloquée par une synchronisation en cours.
    Ok(lock(&state.configs)?
        .clone()
        .into_iter()
        .map(|mut c| {
            c.imap.password.clear();
            c.smtp.password.clear();
            // Protégé : l'ID d'application reste dans le trousseau.
            c.oauth_client_id.clear();
            c
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dossier vide, propre au test, dans le dossier temporaire du système.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("librix-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dossier de test");
        dir
    }

    #[test]
    fn p7_import_recu_en_octets() {
        let raw = tauri::ipc::InvokeBody::Raw(b"From: a@example.com\r\n\r\nCorps".to_vec());
        let (folder, data) = import_request(&raw, Some("perso%3AArchives%2F2026%20%C3%A9t%C3%A9")).expect("demande valide");
        assert_eq!(folder, "perso:Archives/2026 été", "nom de dossier décodé");
        assert_eq!(data, b"From: a@example.com\r\n\r\nCorps", "octets reçus tels quels");
        assert!(import_request(&raw, None).is_err(), "dossier absent refusé");
        let json = tauri::ipc::InvokeBody::Json(serde_json::Value::Null);
        assert!(import_request(&json, Some("perso%3AINBOX")).is_err(), "contenu JSON refusé");
        let big = tauri::ipc::InvokeBody::Raw(vec![b'a'; MAX_IMPORT + 1]);
        assert!(import_request(&big, Some("perso%3AINBOX")).is_err(), "fichier trop gros refusé");
    }

    #[test]
    fn p7_vues_du_corps_a_la_demande() {
        let original = r#"<p onclick="x()">Bonjour <b>Anne</b></p><script>alert(1)</script><img src="https://pistage.example/p.gif">"#;
        let views = body_views_of(original);
        assert!(!views.simple.contains("script") && !views.simple.contains("onclick"), "liste blanche appliquée : {}", views.simple);
        assert!(!views.simple.contains("pistage.example"), "image distante retirée : {}", views.simple);
        assert!(views.simple.contains("<b>Anne</b>"), "mise en forme gardée : {}", views.simple);
        assert_eq!(views.text.trim(), "Bonjour Anne", "texte tiré du corps nettoyé");
    }

    #[test]
    fn s1_fichier_existant_jamais_remplace() {
        let dir = scratch("s1-existant");
        std::fs::write(dir.join("facture.pdf"), b"ancien").unwrap();
        let path = write_new(&dir, "facture.pdf", b"nouveau").unwrap();
        assert_eq!(path, dir.join("facture (1).pdf"));
        assert_eq!(std::fs::read(dir.join("facture.pdf")).unwrap(), b"ancien", "l'existant est intact");
        assert_eq!(std::fs::read(&path).unwrap(), b"nouveau");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn s1_lien_symbolique_casse_jamais_suivi() {
        // Un autre programme pose « facture.pdf » -> un fichier qui n'existe pas
        // encore ; l'écriture ne doit jamais le créer.
        let dir = scratch("s1-lien");
        let target = dir.join("cible-hors-du-dossier");
        std::os::unix::fs::symlink(&target, dir.join("facture.pdf")).unwrap();
        let path = write_new(&dir, "facture.pdf", b"contenu").unwrap();
        assert_eq!(path, dir.join("facture (1).pdf"));
        assert!(!target.exists(), "la cible du lien n'a pas été écrite");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn account(imap_host: &str, smtp_host: &str, password: &str, same: bool) -> AccountConfig {
        serde_json::from_value(serde_json::json!({
            "id": "a1", "name": "Test", "email": "moi@example.fr", "color": "#000",
            "smtpSameCredentials": same,
            "imap": { "host": imap_host, "port": 993, "security": "auto", "auth": "normal",
                      "username": "moi", "password": password },
            "smtp": { "host": smtp_host, "port": 465, "security": "auto", "auth": "normal",
                      "username": "moi", "password": if same { "" } else { password } },
        }))
        .expect("compte de test")
    }

    fn pending() -> crate::windows::Returned {
        crate::windows::Returned {
            account_id: "a1".into(),
            draft: Draft::default(),
            attachments: Vec::new(),
            answered_id: None,
            draft_id: None,
            window: "compose-1".into(),
        }
    }

    #[test]
    fn panique_pendant_l_envoi_rend_le_message() {
        // Lot E5b : une panique pendant l'envoi rend le message à la rédaction.
        let reported = std::cell::RefCell::new(Vec::new());
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _job = SendJob { report: |m: crate::windows::SendFailed| reported.borrow_mut().push(m), message: Some(pending()) };
            std::panic::resume_unwind(Box::new("panne simulée"));
        }));
        assert!(outcome.is_err());
        let reported = reported.into_inner();
        assert_eq!(reported.len(), 1, "échec annoncé une fois");
        assert!(reported[0].error.contains("Éléments envoyés"), "{}", reported[0].error);
        assert_eq!(reported[0].message.window, "compose-1", "rendu à la bonne fenêtre");

        // Message repris par l'envoi (réussi ou échoué normalement) : le garde se tait.
        let mut silent = Vec::new();
        {
            let mut job = SendJob { report: |m: crate::windows::SendFailed| silent.push(m), message: Some(pending()) };
            assert!(job.take().is_some());
        }
        assert!(silent.is_empty());
    }

    #[test]
    fn mot_de_passe_repris_si_rien_ne_change() {
        let existing = account("imap.example.fr", "smtp.example.fr", "secret", true);
        let mut edited = account("IMAP.example.fr", "smtp.example.fr", "", true);
        reuse_passwords(&existing, &mut edited).unwrap();
        assert_eq!(edited.imap.password, "secret");
    }

    #[test]
    fn mot_de_passe_refuse_si_l_hote_imap_change() {
        let existing = account("imap.example.fr", "smtp.example.fr", "secret", true);
        let mut edited = account("imap.attaquant.example", "smtp.example.fr", "", true);
        assert!(reuse_passwords(&existing, &mut edited).is_err());
        assert_eq!(edited.imap.password, "");
    }

    #[test]
    fn s17_mot_de_passe_redemande_si_l_agenda_change_de_serveur() {
        let existing = account("imap.example.fr", "smtp.example.fr", "secret", true);
        let mut edited = account("imap.example.fr", "smtp.example.fr", "", true);
        edited.dav_url = "https://autre.example/dav/".into();
        assert!(reuse_passwords(&existing, &mut edited).is_err(), "adresse de l'agenda changée");
        let mut edited = account("imap.example.fr", "smtp.example.fr", "", true);
        edited.email = "moi@autre.example".into();
        assert!(reuse_passwords(&existing, &mut edited).is_err(), "domaine de l'adresse changé");
        assert_eq!(edited.imap.password, "");
    }

    #[test]
    fn s17_reponse_sur_le_site_de_l_agenda_gardee() {
        let mut existing = account("imap.example.fr", "smtp.example.fr", "secret", true);
        existing.dav_site = "+exemple-site.fr".into();
        let mut edited = account("imap.example.fr", "smtp.example.fr", "", true);
        keep_dav_site(&existing, &mut edited);
        assert_eq!(edited.dav_site, "+exemple-site.fr");
        reuse_passwords(&existing, &mut edited).unwrap();
        assert_eq!(edited.imap.password, "secret");
        // Adresse de l'agenda changée : la question sera reposée.
        let mut edited = account("imap.example.fr", "smtp.example.fr", "", true);
        edited.dav_url = "https://dav.example.fr/".into();
        keep_dav_site(&existing, &mut edited);
        assert_eq!(edited.dav_site, "");
    }

    #[test]
    fn s14_identifiant_de_compte_libre() {
        let id = new_account_id(&[]);
        assert!(id.starts_with("imap"));
        let next = new_account_id(std::slice::from_ref(&id));
        assert_ne!(next, id);
    }

    #[test]
    fn i3_mot_de_passe_redemande_si_le_certificat_de_bridge_change() {
        let pin = |p: &str, c: &mut AccountConfig| {
            c.imap.pinned_cert = p.into();
            c.smtp.pinned_cert = p.into();
        };
        let mut existing = account("127.0.0.1", "127.0.0.1", "secret", true);
        pin(&crate::transport::fingerprint(b"bridge"), &mut existing);
        let mut same = account("127.0.0.1", "127.0.0.1", "", true);
        pin(&crate::transport::fingerprint(b"bridge").to_lowercase(), &mut same);
        reuse_passwords(&existing, &mut same).unwrap();
        assert_eq!(same.imap.password, "secret");

        let mut other = account("127.0.0.1", "127.0.0.1", "", true);
        pin(&crate::transport::fingerprint(b"autre programme"), &mut other);
        assert!(reuse_passwords(&existing, &mut other).is_err());
        assert_eq!(other.imap.password, "");
    }

    #[test]
    fn mot_de_passe_refuse_si_le_smtp_partage_change() {
        let existing = account("imap.example.fr", "smtp.example.fr", "secret", true);
        let mut edited = account("imap.example.fr", "smtp.attaquant.example", "", true);
        assert!(reuse_passwords(&existing, &mut edited).is_err());
    }

    #[test]
    fn mot_de_passe_smtp_separe() {
        let existing = account("imap.example.fr", "smtp.example.fr", "secret", false);
        let mut same = account("imap.example.fr", "smtp.example.fr", "", false);
        reuse_passwords(&existing, &mut same).unwrap();
        assert_eq!(same.smtp.password, "secret");
        let mut moved = account("imap.example.fr", "smtp.attaquant.example", "", false);
        assert!(reuse_passwords(&existing, &mut moved).is_err());
    }

    #[test]
    fn mot_de_passe_saisi_toujours_accepte() {
        let existing = account("imap.example.fr", "smtp.example.fr", "secret", true);
        let mut edited = account("imap.ailleurs.example", "smtp.ailleurs.example", "nouveau", true);
        reuse_passwords(&existing, &mut edited).unwrap();
        assert_eq!(edited.imap.password, "nouveau");
    }
}
