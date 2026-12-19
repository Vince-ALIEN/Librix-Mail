//! Cache local SQLite : arborescence, en-têtes des messages, corps déjà lus.
//!
//! L'interface lit d'abord ici (affichage immédiat, hors ligne) ; la
//! synchronisation avec les serveurs met ensuite le cache à jour.
//!
//! Le cache possède aussi le registre des identifiants de messages vus par
//! l'interface (`MessageId` ⇄ compte/dossier/UID), pour que les lectures du
//! cache n'aient jamais besoin du verrou des connexions réseau.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mail_core::keywords;
use mail_core::search::SearchQuery;
use mail_core::{Account, AttachmentInfo, Flags, Folder, FolderRole, Message, MessageId, MessageSummary};
use rusqlite::{params, Connection, OptionalExtension};

use crate::threads::{ThreadHeaders, ThreadMessage};

/// Les identifiants de messages commencent ici (au-delà de ceux de la démo).
const ID_BASE: MessageId = 1 << 40;

/// Durée pendant laquelle le dossier d'origine d'un message supprimé reste
/// noté (« Restaurer ») ; au-delà, il revient dans la boîte de réception.
pub(crate) const TRASH_ORIGIN_DAYS: i64 = 180;

const SCHEMA: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;

CREATE TABLE IF NOT EXISTS folders (
    account   TEXT    NOT NULL,
    path      TEXT    NOT NULL,
    name      TEXT    NOT NULL,
    parent    TEXT,
    depth     INTEGER NOT NULL,
    role      TEXT    NOT NULL,
    position  INTEGER NOT NULL,
    unread    INTEGER NOT NULL,
    total     INTEGER NOT NULL,
    PRIMARY KEY (account, path)
);

CREATE TABLE IF NOT EXISTS folder_state (
    account       TEXT    NOT NULL,
    path          TEXT    NOT NULL,
    uidvalidity   INTEGER NOT NULL,
    highestmodseq INTEGER,
    exists_count  INTEGER,
    status_mark   TEXT,
    PRIMARY KEY (account, path)
);

CREATE TABLE IF NOT EXISTS messages (
    account     TEXT    NOT NULL,
    path        TEXT    NOT NULL,
    uid         INTEGER NOT NULL,
    from_name   TEXT    NOT NULL,
    from_email  TEXT    NOT NULL,
    subject     TEXT    NOT NULL,
    preview     TEXT    NOT NULL,
    date        INTEGER NOT NULL,
    seen        INTEGER NOT NULL,
    flagged     INTEGER NOT NULL,
    answered    INTEGER NOT NULL,
    attachments INTEGER NOT NULL,
    -- Mots-clés IMAP (lot ET), séparés par une espace, en minuscules.
    keywords    TEXT    NOT NULL DEFAULT '',
    -- En-têtes de discussion (lot U1) ; NULL : pas encore lus sur le serveur.
    message_id  TEXT,
    parents     TEXT,
    recipients  TEXT,
    PRIMARY KEY (account, path, uid)
);
CREATE INDEX IF NOT EXISTS messages_by_date ON messages (account, path, date DESC);

CREATE TABLE IF NOT EXISTS bodies (
    account TEXT    NOT NULL,
    path    TEXT    NOT NULL,
    uid     INTEGER NOT NULL,
    to_addr TEXT    NOT NULL,
    html    TEXT    NOT NULL,
    PRIMARY KEY (account, path, uid)
);

-- Déplacements entre comptes en cours (reprise après un arrêt ou une coupure).
CREATE TABLE IF NOT EXISTS move_journal (
    key        INTEGER PRIMARY KEY,
    account    TEXT    NOT NULL,
    mailbox    TEXT    NOT NULL,
    uid        INTEGER NOT NULL,
    target     TEXT    NOT NULL,
    message_id TEXT    NOT NULL,
    copied     INTEGER NOT NULL
);

-- Actions faites hors connexion, rejouées au retour du réseau.
CREATE TABLE IF NOT EXISTS pending_actions (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    kind    TEXT    NOT NULL,
    account TEXT    NOT NULL,
    mailbox TEXT    NOT NULL,
    uids    TEXT    NOT NULL,
    arg     TEXT    NOT NULL,
    value   INTEGER NOT NULL
);

-- Copies de messages envoyés à déposer dans « Éléments envoyés » quand le
-- serveur IMAP ne répondait pas au moment de l'envoi (relecture complète n° 11).
CREATE TABLE IF NOT EXISTS pending_sent (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    account TEXT    NOT NULL,
    mailbox TEXT    NOT NULL,
    date    INTEGER NOT NULL,
    raw     BLOB    NOT NULL
);

-- Contacts et agenda : carnets / agendas de chaque compte, et leur contenu.
CREATE TABLE IF NOT EXISTS pim_collections (
    account TEXT NOT NULL,
    url     TEXT NOT NULL,
    kind    TEXT NOT NULL,
    name    TEXT NOT NULL,
    color   TEXT NOT NULL,
    -- Lot TA : types d'éléments d'un agenda (VEVENT, VTODO) ; vide : inconnus.
    components TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (account, url)
);

-- `kind` : contacts ou calendar ; `data` : JSON (Contact, ou liste d'Event).
CREATE TABLE IF NOT EXISTS pim_items (
    id         TEXT PRIMARY KEY,
    kind       TEXT NOT NULL,
    account    TEXT NOT NULL,
    collection TEXT NOT NULL,
    url        TEXT NOT NULL,
    etag       TEXT NOT NULL,
    raw        TEXT NOT NULL,
    data       TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS pim_items_by_collection ON pim_items (account, collection);

-- Copies de secours des brouillons jamais arrivés sur le serveur (lot G4 :
-- dans le cache chiffré, plus dans un fichier ni dans le stockage de la fenêtre).
-- `key` : fenêtre de rédaction (`compose-…`) ou brouillon de la fenêtre principale.
CREATE TABLE IF NOT EXISTS draft_backups (
    key  TEXT PRIMARY KEY,
    data TEXT NOT NULL
);

-- Réglages qui nomment des correspondants (règles, signatures) : dans le
-- cache chiffré plutôt que dans le stockage de la fenêtre, en clair sur le
-- disque (audit S8, lot J12b).
CREATE TABLE IF NOT EXISTS prefs (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- Adresses collectées pour la complétion (lot J13) : destinataires des
-- messages envoyés, par compte d'envoi (clé : adresse en minuscules ; retirées
-- avec le compte). `sent` compte les messages des dossiers « Éléments
-- envoyés » gardés dans le cache ; un envoi de Librix Mail note l'adresse tout
-- de suite, sa copie dans « Envoyés » la comptera.
CREATE TABLE IF NOT EXISTS collected_addresses (
    account TEXT    NOT NULL,
    key     TEXT    NOT NULL,
    email   TEXT    NOT NULL,
    name    TEXT    NOT NULL,
    sent    INTEGER NOT NULL,
    last    INTEGER NOT NULL,
    PRIMARY KEY (account, key)
);
-- Adresses écartées de la complétion par l'utilisateur.
CREATE TABLE IF NOT EXISTS forgotten_addresses (
    key TEXT PRIMARY KEY
);

-- Réponses données aux invitations (lot H1), pour les montrer à la relecture :
-- par compte, rendez-vous (`uid`) et occurrence (`recurrence`, vide pour la série) ;
-- `sequence` : version de l'invitation à laquelle on a répondu.
CREATE TABLE IF NOT EXISTS invitation_answers (
    account    TEXT    NOT NULL,
    uid        TEXT    NOT NULL,
    recurrence TEXT    NOT NULL,
    answer     TEXT    NOT NULL,
    sequence   INTEGER NOT NULL,
    PRIMARY KEY (account, uid, recurrence)
);

-- Dossier d'origine des messages envoyés dans « Éléments supprimés » par
-- Librix Mail, pour « Restaurer » : par compte et `Message-ID` (l'UID change
-- avec le dossier) ; un même `Message-ID` peut venir de plusieurs dossiers
-- (message envoyé à soi-même : « Éléments envoyés » et boîte de réception) ;
-- `deleted_at` en secondes, pour oublier les plus anciens.
CREATE TABLE IF NOT EXISTS trash_origins (
    account    TEXT    NOT NULL,
    message_id TEXT    NOT NULL,
    mailbox    TEXT    NOT NULL,
    deleted_at INTEGER NOT NULL,
    PRIMARY KEY (account, message_id, mailbox)
);

-- Accusés de lecture envoyés ou refusés (audit S10), par compte et
-- `Message-ID` : jamais un second accusé, même si le serveur ne garde pas le
-- mot-clé `$MDNSent` ; `at` en secondes, pour oublier les plus anciens.
CREATE TABLE IF NOT EXISTS receipts_done (
    account    TEXT    NOT NULL,
    message_id TEXT    NOT NULL,
    at         INTEGER NOT NULL,
    PRIMARY KEY (account, message_id)
);

-- Relances (lot RL) : messages envoyés dont une réponse est attendue, par
-- compte et `Message-ID` (sans chevrons) ; `due` et `sent_at` en secondes ;
-- `recipients` séparés par un saut de ligne. Gardés que la copie « Éléments
-- envoyés » existe ou non (Outlook.com la range lui-même).
CREATE TABLE IF NOT EXISTS follow_ups (
    account    TEXT    NOT NULL,
    message_id TEXT    NOT NULL,
    due        INTEGER NOT NULL,
    sent_at    INTEGER NOT NULL,
    subject    TEXT    NOT NULL,
    recipients TEXT    NOT NULL,
    PRIMARY KEY (account, message_id)
);

-- Absence répondue par Librix Mail (lot AC), pour les comptes dont le
-- serveur n'a pas de répondeur : réglages (JSON), puis expéditeurs à qui la
-- réponse est partie (clé : adresse en minuscules), une fois par absence.
CREATE TABLE IF NOT EXISTS app_absences (
    account TEXT PRIMARY KEY,
    data    TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS absence_replies (
    account TEXT    NOT NULL,
    key     TEXT    NOT NULL,
    email   TEXT    NOT NULL,
    name    TEXT    NOT NULL,
    at      INTEGER NOT NULL,
    PRIMARY KEY (account, key)
);

CREATE TABLE IF NOT EXISTS accounts (
    id       TEXT    PRIMARY KEY,
    name     TEXT    NOT NULL,
    email    TEXT    NOT NULL,
    color    TEXT    NOT NULL,
    position INTEGER NOT NULL
);

-- Boîte d'envoi (lot BE1) : envois retenus par leur délai d'annulation et
-- messages programmés (lot W2, auparavant dans `scheduled_sends`), dans le
-- cache chiffré, jamais ailleurs. `state` : held, scheduled, sending ou
-- failed ; `due_at`, en secondes Unix ; `send_key`, clé d'envoi d'un envoi
-- retenu (vide sinon) ; `origin`, fenêtre de rédaction d'où vient le message
-- (clé de sa copie de secours) ; `data`, le message en JSON (`outbox::Queued`).
CREATE TABLE IF NOT EXISTS outbox (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    account    TEXT    NOT NULL,
    send_key   TEXT    NOT NULL DEFAULT '',
    state      TEXT    NOT NULL,
    due_at     INTEGER NOT NULL,
    origin     TEXT    NOT NULL DEFAULT '',
    attempts   INTEGER NOT NULL DEFAULT 0,
    last_error TEXT    NOT NULL DEFAULT '',
    data       TEXT    NOT NULL
);
CREATE INDEX IF NOT EXISTS outbox_by_due ON outbox (state, due_at);
";

/// Index plein texte (lot VT2) : objet, expéditeur, destinataires et corps des
/// messages en cache, dans le cache chiffré. Créé après les migrations de
/// colonnes (`recipients`, `cc_list`…), auxquelles ses déclencheurs renvoient.
///
/// - `search_docs` relie chaque document de l'index à son message ;
/// - `search_text` ne garde que l'index (`content=''`), pas une seconde copie
///   des textes, déjà dans `messages` et `bodies` ;
/// - les déclencheurs retirent le document d'un message supprimé, ou dont
///   l'objet, l'expéditeur, les destinataires ou le corps changent : le fil
///   d'indexation (`search_index.rs`) le refait ensuite avec les nouveaux textes.
const SEARCH_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS search_docs (
    docid   INTEGER PRIMARY KEY,
    account TEXT    NOT NULL,
    path    TEXT    NOT NULL,
    uid     INTEGER NOT NULL,
    UNIQUE (account, path, uid)
);
CREATE VIRTUAL TABLE IF NOT EXISTS search_text USING fts5(
    subject, sender, recipients, body,
    content = '', contentless_delete = 1,
    tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TRIGGER IF NOT EXISTS search_message_deleted AFTER DELETE ON messages BEGIN
    DELETE FROM search_text WHERE rowid IN
        (SELECT docid FROM search_docs WHERE account = old.account AND path = old.path AND uid = old.uid);
    DELETE FROM search_docs WHERE account = old.account AND path = old.path AND uid = old.uid;
END;
CREATE TRIGGER IF NOT EXISTS search_message_changed AFTER UPDATE OF subject, from_name, from_email, recipients ON messages
WHEN old.subject IS NOT new.subject OR old.from_name IS NOT new.from_name
  OR old.from_email IS NOT new.from_email OR old.recipients IS NOT new.recipients
BEGIN
    DELETE FROM search_text WHERE rowid IN
        (SELECT docid FROM search_docs WHERE account = new.account AND path = new.path AND uid = new.uid);
    DELETE FROM search_docs WHERE account = new.account AND path = new.path AND uid = new.uid;
END;
CREATE TRIGGER IF NOT EXISTS search_body_saved AFTER INSERT ON bodies BEGIN
    DELETE FROM search_text WHERE rowid IN
        (SELECT docid FROM search_docs WHERE account = new.account AND path = new.path AND uid = new.uid);
    DELETE FROM search_docs WHERE account = new.account AND path = new.path AND uid = new.uid;
END;
CREATE TRIGGER IF NOT EXISTS search_body_changed AFTER UPDATE OF html ON bodies BEGIN
    DELETE FROM search_text WHERE rowid IN
        (SELECT docid FROM search_docs WHERE account = new.account AND path = new.path AND uid = new.uid);
    DELETE FROM search_docs WHERE account = new.account AND path = new.path AND uid = new.uid;
END;
CREATE TRIGGER IF NOT EXISTS search_body_deleted AFTER DELETE ON bodies BEGIN
    DELETE FROM search_text WHERE rowid IN
        (SELECT docid FROM search_docs WHERE account = old.account AND path = old.path AND uid = old.uid);
    DELETE FROM search_docs WHERE account = old.account AND path = old.path AND uid = old.uid;
END;
";

/// Filtre des indésirables (lot SP2, `spam.rs`) : nombre de messages
/// signalés indésirables (`spam`) et légitimes (`ham`) où paraît chaque
/// jeton, et les signalements eux-mêmes avec leurs jetons, pour qu'un message
/// signalé dans l'autre sens soit retiré exactement de ce qu'il avait appris.
/// Un seul modèle pour tous les comptes (décision de Fabrice, 17 décembre 2026).
const SPAM_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS spam_tokens (
    token TEXT    PRIMARY KEY,
    spam  INTEGER NOT NULL DEFAULT 0,
    ham   INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS spam_trained (
    account     TEXT    NOT NULL,
    message_key TEXT    NOT NULL,
    spam        INTEGER NOT NULL,
    tokens      TEXT    NOT NULL,
    PRIMARY KEY (account, message_key)
);
";

/// Jetons gardés au plus dans le modèle : au-delà, ceux vus une seule fois
/// sont oubliés (lot SP2).
const SPAM_MAX_TOKENS: i64 = 200_000;

/// Un signalement appris par le filtre des indésirables, tel que gardé dans
/// le cache et dans la sauvegarde (lot SP2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpamTrained {
    pub account: String,
    pub key: String,
    pub spam: bool,
    pub tokens: Vec<String>,
}

/// Ce que le filtre des indésirables lit d'un message en cache (lot SP2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpamSource {
    /// Clé du message pour le modèle : son `Message-ID`, sinon sa place.
    pub key: String,
    /// Son `Message-ID`, s'il en a un : pour le retrouver après un
    /// déplacement (« Annuler » un signalement, lot SP1).
    pub message_id: Option<String>,
    pub subject: String,
    pub from_email: String,
    /// Corps HTML s'il est en cache (et pas chiffré), sinon `None`.
    pub html: Option<String>,
    pub preview: String,
    pub sender_check: String,
    /// Signature S/MIME vérifiée (lot SP3 : jamais classé indésirable).
    pub verified_signature: bool,
}

/// Relance d'un message envoyé (lot RL), telle que gardée dans le cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowUpRow {
    pub account: String,
    /// `Message-ID` sans chevrons, comme dans la colonne `parents` des messages.
    pub message_id: String,
    /// Échéance, en secondes Unix.
    pub due: i64,
    pub sent_at: i64,
    pub subject: String,
    pub recipients: Vec<String>,
}

/// En-têtes d'un message en cache utiles à une relance (lot RL).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentInfo {
    /// `Message-ID` sans chevrons ; vide s'il n'est pas encore lu sur le serveur.
    pub message_id: String,
    pub subject: String,
    pub recipients: Vec<String>,
    pub date: i64,
}

/// Déplacement inter-comptes enregistré au journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalRow {
    pub key: u64,
    pub source: ImapRef,
    pub target: String,
    pub message_id: Option<String>,
    pub copied: bool,
}

/// État d'un message de la boîte d'envoi (lot BE1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxState {
    /// Retenu par son délai d'annulation : part à `due_at`, annulable d'ici là.
    Held,
    /// Programmé : part à `due_at` ; peut être modifié ou supprimé d'ici là.
    Scheduled,
    /// Confié à un fil d'envoi : ni annulable, ni repris par un autre fil.
    Sending,
    /// Nouvel essai à `due_at` (lot BE2), après un échec passager ou un envoi
    /// interrompu par l'arrêt de Librix Mail : vérifié par son `Message-ID`
    /// avant d'être refait. Modifiable ou supprimable d'ici là.
    Retry,
    /// Échec définitif (lot BE2) : rendu à la rédaction par la fenêtre
    /// principale ([`Cache::outbox_take_failed`]), jamais renvoyé tout seul.
    Failed,
}

impl OutboxState {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Held => "held",
            Self::Scheduled => "scheduled",
            Self::Sending => "sending",
            Self::Retry => "retry",
            Self::Failed => "failed",
        }
    }

    /// État lu dans le cache ; un état inconnu (version plus récente) vaut
    /// [`OutboxState::Failed`] : le message n'est jamais envoyé à l'aveugle.
    fn parse(text: &str) -> Self {
        match text {
            "held" => Self::Held,
            "scheduled" => Self::Scheduled,
            "sending" => Self::Sending,
            "retry" => Self::Retry,
            _ => Self::Failed,
        }
    }
}

/// Message de la boîte d'envoi (lot BE1), tel que gardé dans le cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxRow {
    pub id: i64,
    pub account: String,
    pub state: OutboxState,
    /// Heure d'envoi, en secondes Unix.
    pub due_at: i64,
    /// Nouveaux essais déjà faits après un échec passager (lot BE2).
    pub attempts: u32,
    /// Raison du dernier échec (lot BE2) ; vide s'il n'y en a pas eu.
    pub last_error: String,
    /// Le message en JSON (`outbox::Queued`).
    pub data: String,
}

/// Message à déposer dans la boîte d'envoi (lot BE1).
#[derive(Debug, Clone, Copy)]
pub struct OutboxEntry<'a> {
    pub account: &'a str,
    /// Clé d'envoi d'un envoi retenu : deux messages de même clé ne sont jamais
    /// en attente ensemble. Vide : aucun contrôle.
    pub send_key: &'a str,
    pub state: OutboxState,
    /// Heure d'envoi, en secondes Unix.
    pub due_at: i64,
    /// Fenêtre de rédaction d'où vient le message (clé de sa copie de secours) ; vide s'il n'en a plus.
    pub origin: &'a str,
    /// Le message en JSON (`outbox::Queued`).
    pub data: &'a str,
}

/// Colonnes lues par [`outbox_row`].
const OUTBOX_COLUMNS: &str = "id, account, state, due_at, attempts, last_error, data";

fn outbox_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<OutboxRow> {
    let state: String = r.get(2)?;
    let attempts: i64 = r.get(4)?;
    Ok(OutboxRow {
        id: r.get(0)?,
        account: r.get(1)?,
        state: OutboxState::parse(&state),
        due_at: r.get(3)?,
        attempts: u32::try_from(attempts).unwrap_or(u32::MAX),
        last_error: r.get(5)?,
        data: r.get(6)?,
    })
}

/// Copie d'un message envoyé, à déposer dans « Éléments envoyés » au retour du
/// serveur IMAP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSent {
    /// Numéro de la ligne (0 avant l'enregistrement).
    pub id: i64,
    pub account: String,
    pub mailbox: String,
    /// Date de l'envoi (secondes Unix), gardée comme date de réception du dépôt.
    pub date: i64,
    /// Message tel qu'envoyé, sans `Bcc`.
    pub raw: Vec<u8>,
}

/// Action faite hors connexion, en attente du réseau.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAction {
    pub id: i64,
    /// `flag` (arg = `\Seen` ou `\Flagged`, value = posé ou retiré) ou `move` (arg = dossier cible).
    pub kind: String,
    pub account: String,
    pub mailbox: String,
    pub uids: Vec<u32>,
    pub arg: String,
    pub value: bool,
}

/// Carnet d'adresses ou agenda d'un compte (`account` = `local` : sur cet ordinateur).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PimCollection {
    pub account: String,
    pub url: String,
    pub kind: String,
    pub name: String,
    pub color: String,
    /// Agenda : types d'éléments acceptés (`VEVENT VTODO`, lot TA) ; vide :
    /// inconnu, rendez-vous et tâches tentés.
    pub components: String,
}

/// Contact ou ressource d'agenda en cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PimItem {
    pub id: String,
    pub url: String,
    pub etag: String,
    /// vCard ou iCalendar d'origine.
    pub raw: String,
    /// JSON prêt pour l'interface.
    pub data: String,
}

/// Emplacement d'un message sur un serveur.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImapRef {
    pub account: String,
    pub mailbox: String,
    pub uid: u32,
}

/// Colonnes ajoutées à `bodies` après la première version (migration automatique).
const BODY_EXTRA_COLUMNS: [&str; 15] = [
    "to_list",
    "cc_list",
    // Lot DT : destinataires avec leur nom, un par ligne (un nom peut contenir
    // une virgule) ; vides pour un corps gardé avant la 0.8.1.
    "to_names",
    "cc_names",
    // Lot IM : « 1 » si l'expéditeur est authentifié par le serveur de réception.
    "sender_auth",
    "reply_to",
    "message_id",
    "refs",
    "files",
    "signature",
    "sender_check",
    "receipt_to",
    "receipt_check",
    "unsubscribe",
    "unsubscribe_to",
];

/// Colonne `signature` d'un message examiné et non signé en S/MIME ; vide :
/// pas encore examiné (corps gardé avant le lot D1).
pub(crate) const UNSIGNED: &str = "-";

/// `Message::signature` d'un message pas encore examiné : l'interface demande
/// alors `check_signature`.
pub(crate) const NOT_EXAMINED: &str = "?";

/// Colonne `signature` d'un message chiffré en S/MIME (lot D3a) : son corps
/// n'est pas gardé en clair, seulement le message chiffré (colonne
/// `ciphertext`), déchiffré en mémoire à chaque ouverture.
pub(crate) const ENCRYPTED: &str = "encrypted";

/// Message à indexer (lot VT2), tel que lu dans le cache.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexSource {
    /// Rang du message dans le cache : le passage suivant reprend après lui.
    pub row: i64,
    pub account: String,
    pub path: String,
    pub uid: u32,
    pub subject: String,
    /// Nom et adresse de l'expéditeur.
    pub sender: String,
    /// Destinataires connus : en-têtes de discussion, puis listes du corps.
    pub recipients: String,
    /// Corps en HTML ; `None` s'il n'est pas en cache, ou s'il est chiffré
    /// (jamais indexé en clair).
    pub html: Option<String>,
}

/// Page de résultats d'une recherche dans le cache (lot VT3).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSearch {
    pub results: Vec<MessageSummary>,
    /// Suite de la recherche, plus ancienne ; `None` : tout est rendu.
    pub next: Option<SearchCursor>,
    /// Messages en cache sans leur corps (première page seulement, si la
    /// recherche contient des mots) : leur contenu n'est pas parcouru.
    pub without_body: u64,
}

/// Place d'un message dans les résultats d'une recherche (lot VT3) : la
/// page suivante commence après lui.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SearchCursor {
    /// Date du message, en secondes Unix.
    pub date: i64,
    /// Rang du message dans le cache, pour départager une même date.
    pub row: i64,
}

/// Mot de la recherche en requête FTS5 (lot VT3) : une phrase entre
/// guillemets, dont le dernier mot peut être le début d'un mot plus long
/// (`devi` trouve « devis »), limitée à une colonne de l'index si `column`
/// est donnée. `None` : rien que l'index puisse chercher (ponctuation seule).
fn fts_phrase(column: Option<&str>, word: &str) -> Option<String> {
    let word = word.trim();
    if !word.chars().any(char::is_alphanumeric) {
        return None;
    }
    let phrase = format!("\"{}\"*", word.replace('"', "\"\""));
    Some(match column {
        Some(column) => format!("{column} : {phrase}"),
        None => phrase,
    })
}

/// Condition « le message est trouvé par l'index plein texte » pour la
/// requête FTS5 placée en `param` (lot VT3).
fn indexed(param: &str) -> String {
    format!(
        "(m.account, m.path, m.uid) IN (SELECT d.account, d.path, d.uid FROM search_text t
             JOIN search_docs d ON d.docid = t.rowid WHERE search_text MATCH {param})"
    )
}

/// Valeur ajoutée aux paramètres d'une requête : rend sa place (`?N`).
fn bind(value: rusqlite::types::Value, values: &mut Vec<rusqlite::types::Value>) -> String {
    values.push(value);
    format!("?{}", values.len())
}

/// Motif `LIKE` qui trouve `text` n'importe où, caractères spéciaux de
/// `LIKE` cherchés tels quels (avec `ESCAPE '\'`).
fn like(text: &str) -> String {
    format!("%{}%", text.trim().replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"))
}

/// Un mot de la recherche (lot VT3) : dans l'objet, le nom ou l'adresse de
/// l'expéditeur ou l'aperçu, n'importe où dans le texte (comme avant) ; ou
/// dans l'index plein texte, qui couvre aussi destinataires et corps.
fn word_condition(word: &str, values: &mut Vec<rusqlite::types::Value>) -> String {
    let p = bind(like(word).into(), values);
    let plain = format!(
        "m.subject LIKE {p} ESCAPE '\\' OR m.from_name LIKE {p} ESCAPE '\\'
         OR m.from_email LIKE {p} ESCAPE '\\' OR m.preview LIKE {p} ESCAPE '\\'"
    );
    match fts_phrase(None, word) {
        Some(phrase) => format!("({plain} OR {})", indexed(&bind(phrase.into(), values))),
        None => format!("({plain})"),
    }
}

/// Conditions SQL d'une recherche (lots E7, ET, VT3) sur les messages `m`,
/// leurs valeurs ajoutées à `values`. Les dates sont des jours à l'heure
/// locale.
fn search_conditions(query: &SearchQuery, values: &mut Vec<rusqlite::types::Value>) -> Vec<String> {
    let local_midnight = |day: mail_core::search::Date| {
        let utc = day.utc_midnight();
        utc - i64::from(crate::tz::local_offset(utc))
    };
    let mut conditions: Vec<String> = Vec::new();
    for word in &query.words {
        conditions.push(word_condition(word, values));
    }
    for word in &query.excluded {
        conditions.push(format!("NOT {}", word_condition(word, values)));
    }
    for who in &query.from {
        let p = bind(like(who).into(), values);
        conditions.push(format!("(m.from_name LIKE {p} ESCAPE '\\' OR m.from_email LIKE {p} ESCAPE '\\')"));
    }
    for who in &query.to {
        // Destinataires des messages ouverts, ou de l'index (lot VT3 : aussi
        // les messages jamais ouverts dont les destinataires sont connus).
        let p = bind(like(who).into(), values);
        let opened = format!(
            "EXISTS (SELECT 1 FROM bodies b WHERE b.account = m.account AND b.path = m.path AND b.uid = m.uid
                     AND (b.to_addr LIKE {p} ESCAPE '\\' OR b.cc_list LIKE {p} ESCAPE '\\'))"
        );
        conditions.push(match fts_phrase(Some("recipients"), who) {
            Some(phrase) => format!("({opened} OR {})", indexed(&bind(phrase.into(), values))),
            None => opened,
        });
    }
    for part in &query.subject {
        let p = bind(like(part).into(), values);
        conditions.push(format!("m.subject LIKE {p} ESCAPE '\\'"));
    }
    if let Some(day) = query.before {
        let p = bind(local_midnight(day).into(), values);
        conditions.push(format!("m.date < {p}"));
    }
    if let Some(day) = query.after {
        let p = bind(local_midnight(day).into(), values);
        conditions.push(format!("m.date >= {p}"));
    }
    if let Some(unread) = query.unread {
        let p = bind(i64::from(!unread).into(), values);
        conditions.push(format!("m.seen = {p}"));
    }
    if query.flagged {
        conditions.push("m.flagged = 1".into());
    }
    if query.attachment {
        conditions.push("m.attachments = 1".into());
    }
    // Étiquettes (lot ET) : mot-clé entier, entre espaces.
    for label in &query.labels {
        let p = bind(format!(" {} ", label.to_ascii_lowercase()).into(), values);
        conditions.push(format!("instr(lower(' ' || m.keywords || ' '), {p}) > 0"));
    }
    conditions
}

/// Textes d'un message pour l'index (lot VT2), corps déjà en texte.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexEntry {
    pub account: String,
    pub path: String,
    pub uid: u32,
    pub subject: String,
    pub sender: String,
    pub recipients: String,
    pub body: String,
    /// Corps en cache au moment de la lecture : si ce n'est plus vrai à
    /// l'écriture (corps arrivé entre-temps), le message est laissé pour le
    /// passage suivant.
    pub had_body: bool,
}

/// Informations du corps utiles pour répondre (listes séparées par des virgules).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BodyExtra {
    pub to_list: Vec<String>,
    pub cc_list: Vec<String>,
    /// Destinataires « À » et « Cc » tels que montrés (`Nom <adresse>`), lot DT.
    pub to_names: Vec<String>,
    pub cc_names: Vec<String>,
    pub reply_to: Vec<String>,
    pub message_id: String,
    pub references: String,
    pub attachments: Vec<AttachmentInfo>,
    /// Lu seulement : posé par `allow_images`, remis à zéro si le corps est relu.
    pub images_allowed: bool,
    /// Signature S/MIME vérifiée au téléchargement (JSON de `smime::SignatureInfo`),
    /// [`UNSIGNED`], [`ENCRYPTED`] ou vide (lot D1).
    pub signature: String,
    /// Message chiffré tel que reçu, pour [`ENCRYPTED`] seulement (lot D3a) ;
    /// écrit seulement, relu par [`Cache::ciphertext`].
    pub ciphertext: Vec<u8>,
    /// Expéditeur non authentifié par le serveur de réception (lot G1) : vide,
    /// ou la raison (`authres::DMARC_FAIL`, `authres::SPF_FAIL`).
    pub sender_check: String,
    /// Expéditeur authentifié de façon positive (`authres::authenticated`), lot IM.
    pub sender_verified: bool,
    /// Accusé de lecture demandé (lot AR) : adresse, et raison d'être prudent
    /// (voir `mdn::request`).
    pub receipt_to: String,
    pub receipt_check: String,
    /// Désabonnement proposé (lot DS) : façon et adresse (voir `unsubscribe::offer`).
    pub unsubscribe: String,
    pub unsubscribe_to: String,
}

fn join(list: &[String]) -> String {
    list.join(", ")
}

fn split(s: &str) -> Vec<String> {
    s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// Liste gardée une entrée par ligne : un nom peut contenir une virgule.
fn join_lines(list: &[String]) -> String {
    list.iter().map(|x| x.replace(['\r', '\n'], " ")).collect::<Vec<_>>().join("\n")
}

fn split_lines(s: &str) -> Vec<String> {
    s.lines().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// En-tête d'un message tel que stocké dans le cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub uid: u32,
    pub from_name: String,
    pub from_email: String,
    pub subject: String,
    pub preview: String,
    pub date: i64,
    pub flags: Flags,
    pub has_attachments: bool,
    /// En-têtes de discussion (lot U1) ; `None` : pas lus, relus plus tard
    /// (`missing_thread_headers`), et ceux déjà en cache sont gardés.
    pub thread: Option<ThreadHeaders>,
}

type Res<T> = Result<T, String>;

/// Actions en attente du réseau sur un dossier (lot RC2) : ce que le cache doit
/// montrer tant que le serveur ne les a pas reçues. Sans elles, une
/// synchronisation remettait dans le dossier un message déjà déplacé ou
/// supprimé, avec son ancien état « non lu ».
#[derive(Debug, Default)]
struct PendingOverlay {
    /// Messages dont le déplacement (ou la suppression) attend.
    moved: HashSet<u32>,
    /// Marques à poser (`true`) ou à retirer, dans l'ordre des actions.
    flags: Vec<(u32, String, bool)>,
}

impl PendingOverlay {
    fn is_empty(&self) -> bool {
        self.moved.is_empty() && self.flags.is_empty()
    }

    /// Applique les marques en attente aux drapeaux relus sur le serveur.
    fn apply(&self, uid: u32, flags: &mut Flags) {
        for (_, flag, on) in self.flags.iter().filter(|(u, _, _)| *u == uid) {
            if flag.eq_ignore_ascii_case("\\Seen") {
                flags.seen = *on;
            } else if flag.eq_ignore_ascii_case("\\Flagged") {
                flags.flagged = *on;
            } else if flag.eq_ignore_ascii_case("\\Answered") {
                flags.answered = *on;
            } else if keywords::is_keyword(flag) && keywords::contains(&flags.keywords, flag) != *on {
                let mut list: Vec<&str> = flags.keywords.iter().map(String::as_str).collect();
                if *on {
                    list.push(flag.as_str());
                } else {
                    list.retain(|k| !k.eq_ignore_ascii_case(flag));
                }
                flags.keywords = keywords::normalize(list);
            }
        }
    }
}

/// SQLite et `SQLCipher` initialisés une fois, avant toute autre connexion.
/// Deux connexions ouvertes en même temps au tout début (tests en parallèle,
/// ou démarrage) pouvaient voir `SQLCipher` pas encore prêt : « sqlcipher not
/// initialized », puis `PRAGMA key` refusé (échec intermittent de
/// `g4_cache_chiffre` sur Jenkins, 24 novembre 2026). La première ouverture
/// se fait seule, sur une connexion jetable ; les autres l'attendent.
fn sqlcipher_ready() {
    static READY: std::sync::Once = std::sync::Once::new();
    READY.call_once(|| {
        if let Ok(conn) = Connection::open_in_memory() {
            // Sans effet ; force SQLCipher à finir de s'initialiser ici.
            let _ = conn.query_row("PRAGMA cipher_version", params![], |r| r.get::<_, String>(0));
        }
    });
}

#[expect(clippy::needless_pass_by_value, reason = "utilisée avec map_err, qui passe l'erreur par valeur")]
fn sql(e: rusqlite::Error) -> String {
    tr!("cache local : {e}", e = e)
}

/// Lot BE1 : les messages programmés d'une version précédente (table
/// `scheduled_sends`, lot W2) passent dans la boîte d'envoi, puis l'ancienne
/// table disparaît. Tout ou rien : interrompue, la reprise recommence au
/// lancement suivant sans rien doubler.
fn take_over_scheduled(conn: &Connection) -> Res<()> {
    let old: bool = conn
        .query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'scheduled_sends')", params![], |r| r.get(0))
        .map_err(sql)?;
    if !old {
        return Ok(());
    }
    let tx = conn.unchecked_transaction().map_err(sql)?;
    tx.execute_batch(
        "INSERT INTO outbox (account, state, due_at, data)
             SELECT account, 'scheduled', send_at, data FROM scheduled_sends ORDER BY id;
         DROP TABLE scheduled_sends;",
    )
    .map_err(sql)?;
    tx.commit().map_err(sql)
}

// ------------------------------------------------------------------ chiffrement (lot G4)

/// Clé du cache chiffré (lot G4) : 32 octets tirés au hasard, gardés dans le
/// trousseau du système. Jamais affichée (`Debug` la masque).
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CacheKey([u8; 32]);

impl std::fmt::Debug for CacheKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CacheKey(..)")
    }
}

impl CacheKey {
    /// Nouvelle clé tirée par le générateur du système.
    ///
    /// # Errors
    /// Générateur aléatoire du système indisponible.
    pub(crate) fn random() -> Res<Self> {
        crate::oauth::random_bytes::<32>().map(Self)
    }

    /// La clé en hexadécimal (64 caractères), telle que gardée dans le trousseau.
    pub(crate) fn to_hex(&self) -> String {
        let mut out = String::with_capacity(64);
        for byte in self.0 {
            let _infallible = write!(out, "{byte:02x}");
        }
        out
    }

    /// Relit une clé gardée en hexadécimal ; `None` si elle est abîmée.
    pub(crate) fn from_hex(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut key = [0u8; 32];
        for (byte, pair) in key.iter_mut().zip(text.as_bytes().as_chunks::<2>().0) {
            *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
        }
        Some(Self(key))
    }

    /// Clé brute pour `SQLCipher` (`x'…'`) : pas de dérivation PBKDF2, la clé est
    /// déjà aléatoire, donc pas de seconde d'attente au démarrage.
    fn sqlcipher(&self) -> String {
        format!("x'{}'", self.to_hex())
    }
}

/// Pourquoi le cache chiffré ne s'ouvre pas.
#[derive(Debug)]
pub(crate) enum OpenError {
    /// Fichier chiffré avec une autre clé (clé du trousseau perdue), ou abîmé.
    Unreadable,
    /// Autre erreur (disque plein, droits…).
    Failed(String),
}

/// `path` suivi de `suffix` (`cache.sqlite-wal`, `cache.sqlite-chiffrement`…).
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn remove_if_present(path: &Path) -> Res<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(tr!("chiffrement du cache local : {e}", e = e)),
        _ => Ok(()),
    }
}

/// Fichier SQLite en clair ? Son en-tête est « SQLite format 3 » ; celui d'un
/// fichier chiffré par `SQLCipher` est tiré au hasard.
fn is_plain(path: &Path) -> bool {
    let mut head = [0u8; 16];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && head == *b"SQLite format 3\0"
}

/// Chiffre un cache encore en clair (versions d'avant le lot G4) : copie
/// chiffrée à côté (`sqlcipher_export`), puis remplacement du fichier. Une
/// interruption laisse soit l'ancien fichier en clair, repris au démarrage
/// suivant, soit le nouveau, jamais un mélange.
fn encrypt_plain(path: &Path, key: &CacheKey) -> Res<()> {
    let target = sibling(path, "-chiffrement");
    remove_if_present(&target)?;
    {
        sqlcipher_ready();
        let plain = Connection::open(path).map_err(sql)?;
        let version: i64 = plain.query_row("PRAGMA user_version", params![], |r| r.get(0)).map_err(sql)?;
        let name = target.to_str().ok_or_else(|| tr!("chiffrement du cache local : {e}", e = target.display()))?;
        plain.execute("ATTACH DATABASE ?1 AS chiffre KEY ?2", params![name, key.sqlcipher()]).map_err(sql)?;
        plain.query_row("SELECT sqlcipher_export('chiffre')", params![], |_| Ok(())).map_err(sql)?;
        plain.execute_batch(&format!("PRAGMA chiffre.user_version = {version}; DETACH DATABASE chiffre;")).map_err(sql)?;
    }
    // Ancienne base fermée : son journal (déjà repris par la copie) part avec elle.
    for suffix in ["-wal", "-shm"] {
        remove_if_present(&sibling(path, suffix))?;
    }
    std::fs::rename(&target, path).map_err(|e| tr!("chiffrement du cache local : {e}", e = e))
}

/// Entrée du trousseau qui garde la clé du cache.
const KEY_ENTRY: &str = "cache/key";

fn key_label() -> &'static str {
    tr!("Librix Mail — clé du cache local")
}

/// La clé du cache gardée dans le trousseau, créée au premier lancement ; `None`
/// (erreur notée) si le trousseau ne la garde pas : le cache reste alors en clair.
fn profile_key() -> Option<CacheKey> {
    match crate::secrets::read(KEY_ENTRY, key_label()) {
        Ok(Some(hex)) => {
            if let Some(key) = CacheKey::from_hex(&hex) {
                return Some(key);
            }
        }
        Ok(None) => {}
        Err(e) => {
            crate::diag::report(&tr!("clé du cache indisponible : {e} ; cache ouvert sans chiffrement", e = e));
            return None;
        }
    }
    let key = match CacheKey::random() {
        Ok(key) => key,
        Err(e) => {
            crate::diag::report(&e);
            return None;
        }
    };
    if let Err(e) = crate::secrets::write(KEY_ENTRY, key_label(), &key.to_hex()) {
        crate::diag::report(&tr!("clé du cache indisponible : {e} ; cache ouvert sans chiffrement", e = e));
        return None;
    }
    // Relue avant de servir : une clé que le trousseau ne rendrait pas au
    // prochain démarrage laisserait un cache illisible.
    match crate::secrets::read(KEY_ENTRY, key_label()) {
        Ok(Some(hex)) if CacheKey::from_hex(&hex).as_ref() == Some(&key) => Some(key),
        _ => {
            crate::diag::report(tr!("clé du cache mal relue ; cache ouvert sans chiffrement"));
            None
        }
    }
}

/// Cache du profil ouvert sans chiffrement, faute de trousseau utilisable.
static PLAIN_PROFILE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Vrai si le cache du profil a été ouvert en clair (trousseau indisponible).
pub(crate) fn profile_is_plain() -> bool {
    PLAIN_PROFILE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Retire les caches mis de côté par une ouverture précédente
/// (`cache.sqlite-illisible-…`) ; une erreur est seulement notée.
fn forget_older_asides(path: &Path) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else { return };
    let prefix = format!("{name}-illisible-");
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let is_aside = entry.file_name().to_str().is_some_and(|n| n.starts_with(&prefix));
        let is_file = entry.file_type().is_ok_and(|t| t.is_file());
        if is_aside && is_file {
            if let Err(e) = std::fs::remove_file(entry.path()) {
                crate::diag::report(&tr!("ancien cache non retiré : {e}", e = e));
            }
        }
    }
}

/// Ouvre le cache du profil (lot G4) : chiffré par `SQLCipher`, clé dans le
/// trousseau (dans le coffre en mode portable, lot G4b) ; un cache encore en
/// clair est chiffré au passage. Sans trousseau utilisable, le cache reste en
/// clair comme avant. Un cache chiffré avec une clé perdue (trousseau
/// réinitialisé) est mis de côté, jamais effacé, et un cache neuf le remplace :
/// le courrier se resynchronise.
///
/// # Errors
/// Fichier inutilisable (disque, droits) : l'appelant se replie sur un cache en mémoire.
pub(crate) fn open_profile(path: &Path) -> Res<Cache> {
    let Some(key) = profile_key() else {
        // Dit à l'écran au démarrage, pas seulement dans le journal (audit 0.5.0).
        PLAIN_PROFILE.store(true, std::sync::atomic::Ordering::Relaxed);
        return Cache::open(path);
    };
    PLAIN_PROFILE.store(false, std::sync::atomic::Ordering::Relaxed);
    match Cache::open_encrypted(path, &key) {
        Ok(cache) => Ok(cache),
        Err(OpenError::Failed(e)) => Err(e),
        Err(OpenError::Unreadable) => {
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let aside = sibling(path, &format!("-illisible-{stamp}"));
            // Ménage (audit 0.5.0) : seul le dernier cache mis de côté est
            // gardé ; les précédents sont chiffrés par des clés perdues.
            forget_older_asides(path);
            std::fs::rename(path, &aside).map_err(|e| tr!("chiffrement du cache local : {e}", e = e))?;
            for suffix in ["-wal", "-shm"] {
                remove_if_present(&sibling(path, suffix))?;
            }
            crate::diag::report(&tr!(
                "cache local chiffré avec une clé perdue : mis de côté ({file}), nouveau cache créé",
                file = aside.display()
            ));
            Cache::open_encrypted(path, &key).map_err(|e| match e {
                OpenError::Failed(e) => e,
                OpenError::Unreadable => tr!("cache local illisible").to_string(),
            })
        }
    }
}

/// Clé du cache du profil `path`, lue dans le trousseau sans jamais en créer
/// (accès MCP, lots MCP1 et MCP2) ; `None` si le cache est en clair
/// (trousseau indisponible : l'application le garde alors ainsi).
///
/// # Errors
/// Clé absente du trousseau, ou illisible.
pub(crate) fn existing_key(path: &Path) -> Res<Option<CacheKey>> {
    if is_plain(path) {
        return Ok(None);
    }
    let hex = crate::secrets::read_existing(KEY_ENTRY, key_label())?.ok_or_else(|| tr!("clé du cache local absente du trousseau"))?;
    Ok(Some(CacheKey::from_hex(&hex).ok_or_else(|| tr!("clé du cache local illisible"))?))
}

/// Ouvre, ou crée, une petite base à côté du cache, chiffrée par la même clé
/// (`None` : en clair, comme le cache) : la file des brouillons demandés par
/// un assistant (lot MCP2), écrite par le serveur MCP et lue par
/// l'application, qui ouvrent tous deux le fichier en même temps (WAL).
///
/// # Errors
/// Fichier inutilisable, ou chiffré avec une autre clé.
pub(crate) fn open_annex(path: &Path, key: Option<&CacheKey>) -> Res<Connection> {
    sqlcipher_ready();
    let conn = Connection::open(path).map_err(sql)?;
    if let Some(key) = key {
        conn.execute_batch(&format!("PRAGMA key = \"{}\";", key.sqlcipher())).map_err(sql)?;
    }
    conn.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA busy_timeout = 3000; PRAGMA journal_mode = WAL;").map_err(sql)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ignored = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(conn)
}

/// Version de la base à partir de laquelle l'accès MCP la lit (lot MCP1) :
/// une base plus ancienne n'a pas encore été mise à jour par l'application.
const READ_ONLY_MIN_VERSION: i64 = 5;

/// Ouvre le cache du profil en lecture seule, pour l'accès MCP (lot MCP1),
/// pendant que l'application peut l'utiliser (journal WAL). Contrairement à
/// [`open_profile`], rien n'est jamais écrit : ni clé créée dans le
/// trousseau, ni cache chiffré au passage, ni cache mis de côté, ni schéma
/// mis à jour.
///
/// # Errors
/// Cache absent, clé absente du trousseau ou différente, base trop ancienne.
pub(crate) fn open_profile_read_only(path: &Path) -> Res<Cache> {
    if !path.is_file() {
        return Err(tr!("cache local introuvable : ouvrez Librix Mail une première fois").into());
    }
    let key = existing_key(path)?;
    sqlcipher_ready();
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX | rusqlite::OpenFlags::SQLITE_OPEN_URI;
    let conn = Connection::open_with_flags(path, flags).map_err(sql)?;
    if let Some(key) = &key {
        conn.execute_batch(&format!("PRAGMA key = \"{}\";", key.sqlcipher())).map_err(sql)?;
    }
    conn.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA query_only = ON; PRAGMA busy_timeout = 3000;").map_err(sql)?;
    let version: i64 = match conn.query_row("PRAGMA user_version", params![], |r| r.get(0)) {
        Ok(version) => version,
        Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::NotADatabase => {
            return Err(tr!("cache local illisible avec la clé du trousseau").into());
        }
        Err(e) => return Err(sql(e)),
    };
    if version < READ_ONLY_MIN_VERSION {
        return Err(tr!("cache local d'une version précédente : ouvrez Librix Mail une fois pour le mettre à jour").into());
    }
    Ok(Cache::wrap(conn))
}

pub(crate) fn role_to_str(role: FolderRole) -> &'static str {
    match role {
        FolderRole::Inbox => "inbox",
        FolderRole::Drafts => "drafts",
        FolderRole::Sent => "sent",
        FolderRole::Archive => "archive",
        FolderRole::Trash => "trash",
        FolderRole::Junk => "junk",
        FolderRole::Custom => "custom",
    }
}

fn role_from_str(s: &str) -> FolderRole {
    match s {
        "inbox" => FolderRole::Inbox,
        "drafts" => FolderRole::Drafts,
        "sent" => FolderRole::Sent,
        "archive" => FolderRole::Archive,
        "trash" => FolderRole::Trash,
        "junk" => FolderRole::Junk,
        _ => FolderRole::Custom,
    }
}

pub struct Cache {
    conn: Connection,
    ids: HashMap<MessageId, ImapRef>,
    reverse: HashMap<ImapRef, MessageId>,
    next_id: MessageId,
    revisions: Revisions,
    /// Conversations calculées par compte (lot U1), gardées tant que le compte n'a pas changé.
    conversations: HashMap<String, KeptConversations>,
}

/// Conversation de chaque message d'un compte (lot U1) : (dossier, UID, numéro de conversation).
pub(crate) type Conversations = Arc<[(String, u32, usize)]>;

/// Conversations d'un compte gardées en mémoire, avec ce dont elles dépendent.
struct KeptConversations {
    /// Version du compte au moment du calcul (`Revisions::of_account`).
    revision: u64,
    /// Adresses de l'utilisateur, triées.
    own: Vec<String>,
    found: Conversations,
}

/// Version de la liste de chaque dossier (audit P1) : augmentée à chaque
/// écriture qui change ce que `list` rend (en-têtes, drapeaux, suppressions).
/// L'interface la renvoie à la synchronisation suivante et ne relit la liste
/// que si elle a changé. Départ à l'heure en millisecondes : un cache rouvert
/// (mode portable) ne redonne jamais une version déjà vue.
#[derive(Debug)]
struct Revisions {
    counter: u64,
    /// Version de tous les dossiers (compte supprimé, renommage, arborescence).
    all: u64,
    folders: HashMap<(String, String), u64>,
    /// Version des carnets, agendas et de leur contenu (complétion des
    /// adresses gardée en mémoire tant qu'elle ne change pas, lot J10).
    pim: u64,
    /// Version des adresses collectées (lot J13) : corps d'un message envoyé
    /// gardé, envoi, adresse oubliée.
    addresses: u64,
}

impl Revisions {
    fn starting_now() -> Self {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_millis());
        let start = u64::try_from(now).unwrap_or(1);
        Self { counter: start, all: start, folders: HashMap::new(), pim: start, addresses: start }
    }

    fn touch(&mut self, account: &str, path: &str) {
        self.counter = self.counter.saturating_add(1);
        self.folders.insert((account.to_string(), path.to_string()), self.counter);
    }

    fn touch_all(&mut self) {
        self.counter = self.counter.saturating_add(1);
        self.all = self.counter;
    }

    fn touch_pim(&mut self) {
        self.counter = self.counter.saturating_add(1);
        self.pim = self.counter;
    }

    fn touch_addresses(&mut self) {
        self.counter = self.counter.saturating_add(1);
        self.addresses = self.counter;
    }

    fn of(&self, account: &str, path: &str) -> u64 {
        let folder = self.folders.get(&(account.to_string(), path.to_string())).copied().unwrap_or(0);
        folder.max(self.all)
    }

    /// Version de tout un compte : la plus récente de ses dossiers (lot U1).
    fn of_account(&self, account: &str) -> u64 {
        self.folders.iter().filter(|((a, _), _)| a == account).map(|(_, v)| *v).max().unwrap_or(0).max(self.all)
    }
}

/// N'affiche pas le contenu de la base (messages, adresses).
impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cache").field("known_messages", &self.ids.len()).finish_non_exhaustive()
    }
}

/// Décode les aperçus restés en base64 dans le cache (voir
/// `mimeparse::decode_if_base64`).
fn repair_base64_previews(conn: &Connection) -> Res<()> {
    let broken: Vec<(String, String, u32, String)> = {
        let mut stmt = conn.prepare("SELECT account, path, uid, preview FROM messages").map_err(sql)?;
        let rows = stmt.query_map(params![], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(sql)?;
        rows.filter_map(Result::ok)
            .filter_map(|(a, p, u, preview): (String, String, u32, String)| {
                crate::mimeparse::decode_if_base64(&preview).map(|text| (a, p, u, mail_core::mime::preview(&text, 140)))
            })
            .collect()
    };
    for (account, path, uid, preview) in broken {
        conn.execute(
            "UPDATE messages SET preview = ?4 WHERE account = ?1 AND path = ?2 AND uid = ?3",
            params![account, path, uid, preview],
        )
        .map_err(sql)?;
    }
    Ok(())
}

/// Aperçu gâché par des en-têtes arrivés sans leur ligne vide (lot O) : le
/// texte, puis un délimiteur MIME suivi des en-têtes de la partie suivante
/// (« test --=_librix_… Content-Type: text/html… »). Rend le texte seul, ou
/// `None` si l'aperçu n'a pas cette forme.
fn preview_without_mime_leak(preview: &str) -> Option<String> {
    let lower = preview.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find("--") {
        let start = from + at;
        let rest = &lower[start + 2..];
        let token = rest.find(' ').unwrap_or(rest.len());
        let alone = start == 0 || preview[..start].ends_with(' ');
        if alone && token >= 6 && rest[token..].starts_with(" content-") {
            return Some(preview[..start].trim_end().to_string());
        }
        from = start + 2;
    }
    None
}

/// Répare les aperçus gâchés du cache (voir [`preview_without_mime_leak`]).
fn repair_mime_previews(conn: &Connection) -> Res<()> {
    let broken: Vec<(String, String, u32, String)> = {
        let mut stmt = conn.prepare("SELECT account, path, uid, preview FROM messages WHERE preview LIKE '%--%'").map_err(sql)?;
        let rows = stmt.query_map(params![], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(sql)?;
        rows.filter_map(Result::ok)
            .filter_map(|(a, p, u, preview): (String, String, u32, String)| preview_without_mime_leak(&preview).map(|text| (a, p, u, text)))
            .collect()
    };
    for (account, path, uid, preview) in broken {
        conn.execute(
            "UPDATE messages SET preview = ?4 WHERE account = ?1 AND path = ?2 AND uid = ?3",
            params![account, path, uid, preview],
        )
        .map_err(sql)?;
    }
    Ok(())
}

/// Adresse collectée pour la complétion (lot J13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectedAddress {
    pub email: String,
    pub name: String,
    /// Messages envoyés à cette adresse trouvés dans le cache.
    pub sent: u32,
    /// Date du dernier envoi (secondes depuis 1970).
    pub last: i64,
}

/// Destinataires d'un message envoyé : (nom, adresse). `first` est le premier
/// destinataire tel que gardé (`Nom <adresse>`) : seul son nom est connu.
fn recipients_of(first: &str, to: &str, cc: &str) -> Vec<(String, String)> {
    let named = first.trim().strip_suffix('>').and_then(|f| f.rsplit_once('<')).map(|(name, email)| (name.trim(), email.trim()));
    split(to)
        .into_iter()
        .chain(split(cc))
        .filter(|email| email.contains('@'))
        .map(|email| {
            let name = named.filter(|(_, e)| e.eq_ignore_ascii_case(&email)).map_or("", |(n, _)| n);
            (name.trim_matches('"').to_string(), email)
        })
        .collect()
}

/// Ajoute des destinataires aux adresses collectées. `counted` : ils viennent
/// d'un message de « Envoyés » nouvellement gardé (compté, sauf adresse
/// écartée) ; sinon d'un envoi de Librix Mail (noté, et de nouveau proposé
/// s'il avait été écarté : l'utilisateur vient d'y écrire).
fn collect_addresses(conn: &Connection, account: &str, recipients: &[(String, String)], when: i64, counted: bool) -> Res<()> {
    for (name, email) in recipients {
        let key = email.to_lowercase();
        if counted {
            let forgotten =
                conn.prepare_cached("SELECT 1 FROM forgotten_addresses WHERE key = ?1").map_err(sql)?.exists(params![key]).map_err(sql)?;
            if forgotten {
                continue;
            }
        } else {
            conn.prepare_cached("DELETE FROM forgotten_addresses WHERE key = ?1").map_err(sql)?.execute(params![key]).map_err(sql)?;
        }
        conn.prepare_cached(
            "INSERT INTO collected_addresses (account, key, email, name, sent, last) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(account, key) DO UPDATE SET
               name = CASE WHEN excluded.name = '' THEN collected_addresses.name ELSE excluded.name END,
               sent = collected_addresses.sent + excluded.sent,
               last = MAX(collected_addresses.last, excluded.last)",
        )
        .map_err(sql)?
        .execute(params![account, key, email, name, i64::from(counted), when])
        .map_err(sql)?;
    }
    Ok(())
}

/// Reprise de l'historique (lot J13) : destinataires des messages de
/// « Éléments envoyés » déjà gardés dans le cache, une fois pour toutes.
fn collect_sent_history(conn: &Connection) -> Res<()> {
    let sent: Vec<(String, String, String, String, i64)> = {
        let mut stmt = conn
            .prepare(
                "SELECT b.account, b.to_addr, b.to_list, b.cc_list, m.date FROM bodies b
                 JOIN messages m ON m.account = b.account AND m.path = b.path AND m.uid = b.uid
                 JOIN folders f ON f.account = b.account AND f.path = b.path
                 WHERE f.role = 'sent'",
            )
            .map_err(sql)?;
        let rows = stmt.query_map(params![], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)?
    };
    let tx = conn.unchecked_transaction().map_err(sql)?;
    for (account, first, to, cc, date) in sent {
        collect_addresses(&tx, &account, &recipients_of(&first, &to, &cc), date, true)?;
    }
    tx.commit().map_err(sql)
}

/// Préfixe des réglages écrits par les versions précédentes (ancien nom technique).
const OLD_PREF_PREFIX: &str = "vortex.";
/// Préfixe des réglages, à la place de [`OLD_PREF_PREFIX`].
const PREF_PREFIX: &str = "librix.";

/// Reprend sous [`PREF_PREFIX`] les réglages des versions précédentes. Un
/// réglage déjà présent sous le nouveau nom l'emporte ; l'ancien est retiré.
fn take_over_old_prefs(conn: &Connection) -> Res<()> {
    let old_keys = "substr(key, 1, length(?1)) = ?1";
    conn.execute(
        &format!("UPDATE OR IGNORE prefs SET key = ?2 || substr(key, length(?1) + 1) WHERE {old_keys}"),
        params![OLD_PREF_PREFIX, PREF_PREFIX],
    )
    .map_err(sql)?;
    conn.execute(&format!("DELETE FROM prefs WHERE {old_keys}"), params![OLD_PREF_PREFIX]).map_err(sql)?;
    Ok(())
}

impl Cache {
    pub fn open(path: &Path) -> Res<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| tr!("création de {path} impossible : {e}", path = dir.display(), e = e))?;
        }
        sqlcipher_ready();
        Self::init(Connection::open(path).map_err(sql)?)
    }

    /// Ouvre le cache chiffré par `key` (lot G4) ; un cache encore en clair est
    /// chiffré au passage (`encrypt_plain`).
    ///
    /// # Errors
    /// `Unreadable` si le fichier est chiffré avec une autre clé ou abîmé ;
    /// `Failed` pour toute autre erreur.
    pub(crate) fn open_encrypted(path: &Path, key: &CacheKey) -> Result<Self, OpenError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| OpenError::Failed(tr!("création de {path} impossible : {e}", path = dir.display(), e = e)))?;
        }
        if is_plain(path) {
            encrypt_plain(path, key).map_err(OpenError::Failed)?;
        }
        sqlcipher_ready();
        let conn = Connection::open(path).map_err(|e| OpenError::Failed(sql(e)))?;
        // La clé avant toute autre instruction ; fichiers temporaires en mémoire,
        // jamais en clair sur le disque.
        conn.execute_batch(&format!("PRAGMA key = \"{}\"; PRAGMA temp_store = MEMORY;", key.sqlcipher()))
            .map_err(|e| OpenError::Failed(sql(e)))?;
        match conn.query_row("SELECT count(*) FROM sqlite_master", params![], |r| r.get::<_, i64>(0)) {
            Ok(_) => {}
            Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::NotADatabase => return Err(OpenError::Unreadable),
            Err(e) => return Err(OpenError::Failed(sql(e))),
        }
        Self::init(conn).map_err(OpenError::Failed)
    }

    /// Cache éphémère (tests, ou repli si le fichier est inutilisable).
    pub fn in_memory() -> Res<Self> {
        sqlcipher_ready();
        Self::init(Connection::open_in_memory().map_err(sql)?)
    }

    fn init(conn: Connection) -> Res<Self> {
        conn.execute_batch(SCHEMA).map_err(sql)?;
        take_over_scheduled(&conn)?;
        take_over_old_prefs(&conn)?;
        // Requêtes préparées gardées (audit P7) : de quoi tenir les plus fréquentes.
        conn.set_prepared_statement_cache_capacity(64);
        // Migration : ajoute les colonnes manquantes d'une base plus ancienne.
        let existing: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(bodies)").map_err(sql)?;
            let rows = stmt.query_map(params![], |r| r.get::<_, String>(1)).map_err(sql)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql)?
        };
        for column in BODY_EXTRA_COLUMNS {
            if !existing.iter().any(|c| c == column) {
                conn.execute_batch(&format!("ALTER TABLE bodies ADD COLUMN {column} TEXT NOT NULL DEFAULT ''")).map_err(sql)?;
            }
        }
        let folder_columns: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(folders)").map_err(sql)?;
            let rows = stmt.query_map(params![], |r| r.get::<_, String>(1)).map_err(sql)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql)?
        };
        let body_columns: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(bodies)").map_err(sql)?;
            let rows = stmt.query_map(params![], |r| r.get::<_, String>(1)).map_err(sql)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql)?
        };
        if !body_columns.iter().any(|c| c == "images") {
            conn.execute_batch("ALTER TABLE bodies ADD COLUMN images INTEGER NOT NULL DEFAULT 0").map_err(sql)?;
        }
        if !body_columns.iter().any(|c| c == "ciphertext") {
            conn.execute_batch("ALTER TABLE bodies ADD COLUMN ciphertext BLOB").map_err(sql)?;
        }
        // Lot U1 : en-têtes de discussion, NULL sur une base ancienne (relus en arrière-plan).
        let message_columns: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(messages)").map_err(sql)?;
            let rows = stmt.query_map(params![], |r| r.get::<_, String>(1)).map_err(sql)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql)?
        };
        for column in ["message_id", "parents", "recipients"] {
            if !message_columns.iter().any(|c| c == column) {
                conn.execute_batch(&format!("ALTER TABLE messages ADD COLUMN {column} TEXT")).map_err(sql)?;
            }
        }
        // Lot ET : mots-clés (étiquettes). Les drapeaux de tous les dossiers
        // sont relus une fois (CONDSTORE oublié), pour retrouver les
        // étiquettes posées avant par Thunderbird ou un autre logiciel.
        if !message_columns.iter().any(|c| c == "keywords") {
            conn.execute_batch(
                "ALTER TABLE messages ADD COLUMN keywords TEXT NOT NULL DEFAULT '';
                 UPDATE folder_state SET highestmodseq = NULL;",
            )
            .map_err(sql)?;
        }
        // Lot TA : types d'éléments des agendas (rendez-vous, tâches).
        let collection_columns: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(pim_collections)").map_err(sql)?;
            let rows = stmt.query_map(params![], |r| r.get::<_, String>(1)).map_err(sql)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql)?
        };
        if !collection_columns.iter().any(|c| c == "components") {
            conn.execute_batch("ALTER TABLE pim_collections ADD COLUMN components TEXT NOT NULL DEFAULT ''").map_err(sql)?;
        }
        if !folder_columns.iter().any(|c| c == "subscribed") {
            conn.execute_batch("ALTER TABLE folders ADD COLUMN subscribed INTEGER NOT NULL DEFAULT 1").map_err(sql)?;
        }
        // Synchronisation incrémentale (CONDSTORE) : NULL = inconnu, d'où une
        // synchronisation complète au premier passage sur une base ancienne.
        let state_columns: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(folder_state)").map_err(sql)?;
            let rows = stmt.query_map(params![], |r| r.get::<_, String>(1)).map_err(sql)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql)?
        };
        // Lot VS1 : empreinte `STATUS` de la dernière relecture complète par le
        // passage de fond ; NULL : dossier à relire.
        for (column, kind) in [("highestmodseq", "INTEGER"), ("exists_count", "INTEGER"), ("status_mark", "TEXT")] {
            if !state_columns.iter().any(|c| c == column) {
                conn.execute_batch(&format!("ALTER TABLE folder_state ADD COLUMN {column} {kind}")).map_err(sql)?;
            }
        }
        // Version 1 : l'objet vide n'est plus enregistré en toutes lettres
        // (« (sans objet) », traduit à l'affichage).
        let version: i64 = conn.query_row("PRAGMA user_version", params![], |r| r.get(0)).map_err(sql)?;
        if version < 1 {
            conn.execute_batch("UPDATE messages SET subject = '' WHERE subject = '(sans objet)'; PRAGMA user_version = 1;").map_err(sql)?;
        }
        // Version 2 : aperçus restés en base64 (début d'une partie base64 que
        // `mail-parser` ne décodait pas), décodés une fois pour toutes.
        if version < 2 {
            repair_base64_previews(&conn)?;
            conn.execute_batch("PRAGMA user_version = 2;").map_err(sql)?;
        }
        // Version 4 : adresses collectées pour la complétion, par compte
        // (lot J13), à partir des messages envoyés déjà gardés. La table d'une
        // version 3 (sans compte) est refaite.
        if version < 4 {
            conn.execute_batch("DROP TABLE IF EXISTS collected_addresses;").map_err(sql)?;
            conn.execute_batch(SCHEMA).map_err(sql)?;
            collect_sent_history(&conn)?;
            conn.execute_batch("PRAGMA user_version = 4;").map_err(sql)?;
        }
        // Version 5 : aperçus gâchés par des en-têtes arrivés sans leur ligne
        // vide (lot O), réparés une fois pour toutes.
        if version < 5 {
            repair_mime_previews(&conn)?;
            conn.execute_batch("PRAGMA user_version = 5;").map_err(sql)?;
        }
        // Lot VT2 : index plein texte, rempli ensuite en arrière-plan.
        conn.execute_batch(SEARCH_SCHEMA).map_err(sql)?;
        // Lot SP2 : filtre des indésirables.
        conn.execute_batch(SPAM_SCHEMA).map_err(sql)?;
        Ok(Self::wrap(conn))
    }

    /// Cache autour d'une base déjà prête.
    fn wrap(conn: Connection) -> Self {
        Self {
            conn,
            ids: HashMap::new(),
            reverse: HashMap::new(),
            next_id: ID_BASE,
            revisions: Revisions::starting_now(),
            conversations: HashMap::new(),
        }
    }

    // ------------------------------------------------------------ identifiants

    pub fn id_for(&mut self, r: ImapRef) -> MessageId {
        if let Some(id) = self.reverse.get(&r) {
            return *id;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.ids.insert(id, r.clone());
        self.reverse.insert(r, id);
        id
    }

    /// Identifiant provisoire, non relié à un message (serveur sans UIDPLUS).
    /// Il est réservé : aucun message ne le recevra ensuite (relecture Y1 : un
    /// brouillon et un vrai message partageaient le même numéro, et remplacer
    /// le brouillon supprimait le message).
    pub fn fresh_id(&mut self) -> MessageId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn imap_ref(&self, id: MessageId) -> Option<ImapRef> {
        self.ids.get(&id).cloned()
    }

    pub fn forget(&mut self, id: MessageId) {
        if let Some(r) = self.ids.remove(&id) {
            self.reverse.remove(&r);
        }
    }

    // ------------------------------------------------------------ comptes

    /// Liste des comptes affichés (copie, pour lire sans verrou réseau).
    pub fn set_accounts(&mut self, accounts: &[Account]) -> Res<()> {
        let tx = self.conn.savepoint().map_err(sql)?;
        tx.execute("DELETE FROM accounts", params![]).map_err(sql)?;
        for (i, a) in accounts.iter().enumerate() {
            tx.execute(
                "INSERT INTO accounts (id, name, email, color, position) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![a.id, a.name, a.email, a.color, i64::try_from(i).unwrap_or(i64::MAX)],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)
    }

    pub fn accounts(&self) -> Res<Vec<Account>> {
        let mut stmt = self.conn.prepare("SELECT id, name, email, color FROM accounts ORDER BY position").map_err(sql)?;
        let rows = stmt
            .query_map(params![], |r| Ok(Account { id: r.get(0)?, name: r.get(1)?, email: r.get(2)?, color: r.get(3)? }))
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Efface tout ce qui concerne un compte supprimé, ou dont le serveur a
    /// changé : y compris les actions en attente et les déplacements
    /// interrompus, qui désignent des messages de l'ancien serveur et ne
    /// doivent jamais être rejoués sur le nouveau (relecture Y6).
    pub fn delete_account(&mut self, account: &str) -> Res<()> {
        self.revisions.touch_all();
        let tx = self.conn.savepoint().map_err(sql)?;
        // Adresses collectées depuis ce compte (lot J13) : celles écrites
        // depuis un autre compte restent proposées.
        for table in [
            "folders",
            "folder_state",
            "messages",
            "bodies",
            "pending_actions",
            "move_journal",
            "pending_sent",
            "trash_origins",
            "collected_addresses",
            "outbox",
            "receipts_done",
            "follow_ups",
            "app_absences",
            "absence_replies",
            // Réponses aux invitations du compte (audit S14).
            "invitation_answers",
        ] {
            tx.execute(&format!("DELETE FROM {table} WHERE account = ?1"), params![account]).map_err(sql)?;
        }
        // Déplacements vers ce compte depuis un autre : la cible n'existe plus.
        let prefix = format!("{account}:");
        tx.execute("DELETE FROM move_journal WHERE substr(target, 1, length(?1)) = ?1", params![prefix]).map_err(sql)?;
        tx.commit().map_err(sql)?;
        self.ids.retain(|_, r| r.account != account);
        self.reverse.retain(|r, _| r.account != account);
        Ok(())
    }

    // ------------------------------------------------------------ dossiers

    /// Remplace l'arborescence d'un compte et purge les dossiers disparus.
    pub fn save_folders(&mut self, account: &str, folders: &[Folder]) -> Res<()> {
        let tx = self.conn.savepoint().map_err(sql)?;
        tx.execute("DELETE FROM folders WHERE account = ?1", params![account]).map_err(sql)?;
        for (i, f) in folders.iter().enumerate() {
            let parent: Option<String> = f.parent_id.as_deref().and_then(|p| p.split_once(':')).map(|(_, path)| path.to_string());
            tx.execute(
                "INSERT INTO folders (account, path, name, parent, depth, role, position, unread, total, subscribed)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    account,
                    f.path,
                    f.name,
                    parent,
                    f.depth,
                    role_to_str(f.role),
                    i64::try_from(i).unwrap_or(i64::MAX),
                    f.unread,
                    f.total,
                    f.subscribed
                ],
            )
            .map_err(sql)?;
        }
        let mut removed = 0;
        for table in ["folder_state", "messages", "bodies"] {
            removed += tx
                .execute(
                    &format!(
                        "DELETE FROM {table} WHERE account = ?1
                         AND path NOT IN (SELECT path FROM folders WHERE account = ?1)"
                    ),
                    params![account],
                )
                .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        // Seulement si un dossier disparu avait des messages : relire
        // l'arborescence à chaque synchronisation ne rend pas les listes « changées ».
        if removed > 0 {
            self.revisions.touch_all();
        }
        Ok(())
    }

    pub fn folders(&self, account: &str) -> Res<Vec<Folder>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT path, name, parent, depth, role, unread, total, subscribed
                 FROM folders WHERE account = ?1 ORDER BY position",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![account], |r| {
                let path: String = r.get(0)?;
                let parent: Option<String> = r.get(2)?;
                let role = role_from_str(&r.get::<_, String>(4)?);
                let stored: String = r.get(1)?;
                Ok(Folder {
                    id: format!("{account}:{path}"),
                    account_id: account.to_string(),
                    // Dossier spécial : nommé dans la langue de l'interface au moment de la
                    // lecture, pas dans celle de la dernière synchronisation (lot E3).
                    name: crate::router::role_name(role).map_or(stored, str::to_owned),
                    parent_id: parent.map(|p| format!("{account}:{p}")),
                    path,
                    depth: r.get(3)?,
                    role,
                    unread: r.get(5)?,
                    total: r.get(6)?,
                    subscribed: r.get(7)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Arborescence de tous les comptes, dans l'ordre des comptes.
    pub fn all_folders(&self) -> Res<Vec<Folder>> {
        let mut out = Vec::new();
        for a in self.accounts()? {
            out.extend(self.folders(&a.id)?);
        }
        Ok(out)
    }

    /// Ajuste le compteur de non-lus après un changement local.
    pub fn adjust_unread(&mut self, account: &str, path: &str, delta: i64) -> Res<()> {
        self.conn
            .execute("UPDATE folders SET unread = MAX(0, unread + ?3) WHERE account = ?1 AND path = ?2", params![account, path, delta])
            .map_err(sql)?;
        Ok(())
    }

    // ------------------------------------------------------------ état d'un dossier

    pub fn uid_validity(&self, account: &str, path: &str) -> Res<Option<u32>> {
        self.conn
            .query_row("SELECT uidvalidity FROM folder_state WHERE account = ?1 AND path = ?2", params![account, path], |r| {
                r.get::<_, u32>(0)
            })
            .optional()
            .map_err(sql)
    }

    /// Enregistre l'UIDVALIDITY ; s'il change, le MODSEQ mémorisé ne vaut plus rien.
    pub fn set_uid_validity(&mut self, account: &str, path: &str, value: u32) -> Res<()> {
        self.conn
            .execute(
                "INSERT INTO folder_state (account, path, uidvalidity) VALUES (?1, ?2, ?3)
                 ON CONFLICT (account, path) DO UPDATE SET
                     highestmodseq = CASE WHEN uidvalidity = excluded.uidvalidity THEN highestmodseq END,
                     exists_count  = CASE WHEN uidvalidity = excluded.uidvalidity THEN exists_count END,
                     status_mark   = CASE WHEN uidvalidity = excluded.uidvalidity THEN status_mark END,
                     uidvalidity   = excluded.uidvalidity",
                params![account, path, value],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// État de la dernière synchronisation réussie (RFC 7162) : HIGHESTMODSEQ
    /// et nombre de messages du dossier à ce moment-là. `None` : inconnu.
    pub fn modseq_state(&self, account: &str, path: &str) -> Res<Option<(u64, Option<u32>)>> {
        let row = self
            .conn
            .query_row(
                "SELECT highestmodseq, exists_count FROM folder_state WHERE account = ?1 AND path = ?2",
                params![account, path],
                |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<u32>>(1)?)),
            )
            .optional()
            .map_err(sql)?;
        Ok(row.and_then(|(modseq, exists)| Some((u64::try_from(modseq?).ok()?, exists))))
    }

    /// Mémorise l'état d'une synchronisation réussie (`None` : à refaire en entier).
    /// Sans effet si l'UIDVALIDITY du dossier n'est pas encore enregistré.
    pub fn set_modseq_state(&mut self, account: &str, path: &str, modseq: Option<u64>, exists: u32) -> Res<()> {
        let modseq: Option<i64> = modseq.and_then(|m| i64::try_from(m).ok());
        self.conn
            .execute(
                "UPDATE folder_state SET highestmodseq = ?3, exists_count = ?4 WHERE account = ?1 AND path = ?2",
                params![account, path, modseq, exists],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Empreinte `STATUS` enregistrée après la dernière relecture complète du
    /// dossier par le passage de fond (lot VS1). `None` : jamais relu ainsi,
    /// ou à relire.
    pub fn status_mark(&self, account: &str, path: &str) -> Res<Option<String>> {
        let row = self
            .conn
            .query_row("SELECT status_mark FROM folder_state WHERE account = ?1 AND path = ?2", params![account, path], |r| {
                r.get::<_, Option<String>>(0)
            })
            .optional()
            .map_err(sql)?;
        Ok(row.flatten())
    }

    /// Mémorise l'empreinte `STATUS` d'une relecture complète réussie (lot VS1).
    /// Sans effet si l'UIDVALIDITY du dossier n'est pas encore enregistré.
    pub fn set_status_mark(&mut self, account: &str, path: &str, mark: &str) -> Res<()> {
        self.conn
            .execute("UPDATE folder_state SET status_mark = ?3 WHERE account = ?1 AND path = ?2", params![account, path, mark])
            .map_err(sql)?;
        Ok(())
    }

    /// Vide le contenu d'un dossier (UIDVALIDITY changé : les UID ne valent plus rien).
    pub fn reset_folder(&mut self, account: &str, path: &str) -> Res<()> {
        self.revisions.touch(account, path);
        let tx = self.conn.savepoint().map_err(sql)?;
        for table in ["messages", "bodies"] {
            tx.execute(&format!("DELETE FROM {table} WHERE account = ?1 AND path = ?2"), params![account, path]).map_err(sql)?;
        }
        // Dossier renuméroté : les actions en attente et les déplacements
        // interrompus portent des UID qui désignent désormais d'autres messages
        // (relecture complète n° 2). Un déplacement déjà copié laisse au pire un
        // doublon, jamais une suppression du mauvais message.
        for table in ["pending_actions", "move_journal"] {
            tx.execute(&format!("DELETE FROM {table} WHERE account = ?1 AND mailbox = ?2"), params![account, path]).map_err(sql)?;
        }
        // Cache vidé : la prochaine synchronisation repart de zéro.
        tx.execute(
            "UPDATE folder_state SET highestmodseq = NULL, exists_count = NULL, status_mark = NULL WHERE account = ?1 AND path = ?2",
            params![account, path],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        self.ids.retain(|_, r| !(r.account == account && r.mailbox == path));
        self.reverse.retain(|r, _| !(r.account == account && r.mailbox == path));
        Ok(())
    }

    /// Dossier renommé ou déplacé sur le serveur : ses messages (et ceux de ses
    /// sous-dossiers) suivent dans le cache, sans tout retélécharger.
    pub fn rename_path(&mut self, account: &str, old: &str, new: &str, delimiter: char) -> Res<()> {
        self.revisions.touch_all();
        let prefix = format!("{old}{delimiter}");
        let tail = i64::try_from(old.chars().count()).unwrap_or(i64::MAX).saturating_add(1);
        let prefix_len = i64::try_from(prefix.chars().count()).unwrap_or(i64::MAX);
        let tx = self.conn.savepoint().map_err(sql)?;
        for (table, column) in [
            ("messages", "path"),
            ("bodies", "path"),
            ("folder_state", "path"),
            ("folders", "path"),
            ("move_journal", "mailbox"),
            ("pending_actions", "mailbox"),
            // Audit B6 : « Restaurer », copies d'envoi en attente, dossier parent.
            ("trash_origins", "mailbox"),
            ("pending_sent", "mailbox"),
            ("folders", "parent"),
        ] {
            tx.execute(
                &format!(
                    "UPDATE {table} SET {column} = ?3 || substr({column}, ?4)
                     WHERE account = ?1 AND ({column} = ?2 OR substr({column}, 1, ?5) = ?6)"
                ),
                params![account, old, new, tail, prefix_len, prefix],
            )
            .map_err(sql)?;
        }
        // Dossiers cibles notés « compte:dossier » : déplacements interrompus
        // (même venus d'un autre compte) et déplacements en attente (audit B6).
        let folder_id = format!("{account}:{old}");
        let folder_prefix = format!("{folder_id}{delimiter}");
        let id_tail = i64::try_from(folder_id.chars().count()).unwrap_or(i64::MAX).saturating_add(1);
        let id_prefix_len = i64::try_from(folder_prefix.chars().count()).unwrap_or(i64::MAX);
        for (table, column, only) in [("move_journal", "target", ""), ("pending_actions", "arg", " AND kind = 'move'")] {
            tx.execute(
                &format!(
                    "UPDATE {table} SET {column} = ?1 || substr({column}, ?2)
                     WHERE ({column} = ?3 OR substr({column}, 1, ?4) = ?5){only}"
                ),
                params![format!("{account}:{new}"), id_tail, folder_id, id_prefix_len, folder_prefix],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        let moved = |mailbox: &str| -> Option<String> {
            if mailbox == old {
                Some(new.to_string())
            } else {
                mailbox.strip_prefix(prefix.as_str()).map(|rest| format!("{new}{delimiter}{rest}"))
            }
        };
        let mut renamed = Vec::new();
        for (id, r) in &self.ids {
            if r.account == account {
                if let Some(mailbox) = moved(&r.mailbox) {
                    renamed.push((*id, r.clone(), ImapRef { mailbox, ..r.clone() }));
                }
            }
        }
        for (id, before, after) in renamed {
            self.reverse.remove(&before);
            self.reverse.insert(after.clone(), id);
            self.ids.insert(id, after);
        }
        Ok(())
    }

    // ------------------------------------------------------------ messages

    pub fn cached_uids(&self, account: &str, path: &str) -> Res<Vec<u32>> {
        let mut stmt = self.conn.prepare("SELECT uid FROM messages WHERE account = ?1 AND path = ?2 ORDER BY uid").map_err(sql)?;
        let rows = stmt.query_map(params![account, path], |r| r.get::<_, u32>(0)).map_err(sql)?;
        rows.collect::<Result<Vec<u32>, _>>().map_err(sql)
    }

    pub fn upsert_headers(&mut self, account: &str, path: &str, headers: &[Header]) -> Res<()> {
        if headers.is_empty() {
            return Ok(());
        }
        // Actions en attente : un message déplacé ne revient pas, ses marques
        // en attente l'emportent sur celles du serveur (lot RC2).
        let overlay = self.pending_overlay(account, path)?;
        let adjusted: Vec<Header>;
        let headers = if overlay.is_empty() {
            headers
        } else {
            adjusted = headers
                .iter()
                .filter(|h| !overlay.moved.contains(&h.uid))
                .cloned()
                .map(|mut h| {
                    overlay.apply(h.uid, &mut h.flags);
                    h
                })
                .collect();
            if adjusted.is_empty() {
                return Ok(());
            }
            adjusted.as_slice()
        };
        self.revisions.touch(account, path);
        let tx = self.conn.savepoint().map_err(sql)?;
        {
            // Requête préparée une fois pour toute la tranche (audit P7).
            let mut insert = tx
                .prepare_cached(
                    // Lot U1 : en-têtes de discussion inconnus (NULL) : ceux déjà en cache restent.
                    "INSERT INTO messages
                       (account, path, uid, from_name, from_email, subject, preview, date,
                        seen, flagged, answered, attachments, message_id, parents, recipients, keywords)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                     ON CONFLICT (account, path, uid) DO UPDATE SET
                       from_name = excluded.from_name, from_email = excluded.from_email,
                       subject = excluded.subject, preview = excluded.preview, date = excluded.date,
                       seen = excluded.seen, flagged = excluded.flagged, answered = excluded.answered,
                       keywords = excluded.keywords, attachments = excluded.attachments,
                       message_id = COALESCE(excluded.message_id, messages.message_id),
                       parents = COALESCE(excluded.parents, messages.parents),
                       recipients = COALESCE(excluded.recipients, messages.recipients)",
                )
                .map_err(sql)?;
            for h in headers {
                insert
                    .execute(params![
                        account,
                        path,
                        h.uid,
                        h.from_name,
                        h.from_email,
                        h.subject,
                        h.preview,
                        h.date,
                        h.flags.seen,
                        h.flags.flagged,
                        h.flags.answered,
                        h.has_attachments,
                        h.thread.as_ref().map(|t| t.message_id.as_str()),
                        h.thread.as_ref().map(|t| t.parents.join(" ")),
                        h.thread.as_ref().map(|t| t.recipients.join(" ")),
                        keywords::join(&h.flags.keywords)
                    ])
                    .map_err(sql)?;
            }
        }
        tx.commit().map_err(sql)
    }

    /// Messages d'un dossier dont les en-têtes de discussion n'ont pas encore
    /// été lus (lot U1), les plus récents d'abord, au plus `limit`.
    pub fn missing_thread_headers(&self, account: &str, path: &str, limit: usize) -> Res<Vec<u32>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT uid FROM messages WHERE account = ?1 AND path = ?2 AND message_id IS NULL ORDER BY uid DESC LIMIT ?3")
            .map_err(sql)?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = stmt.query_map(params![account, path, limit], |r| r.get::<_, u32>(0)).map_err(sql)?;
        rows.collect::<Result<Vec<u32>, _>>().map_err(sql)
    }

    /// En-têtes de discussion relus sur le serveur (lot U1). Un message qui
    /// n'en a pas les reçoit vides : il n'est pas redemandé.
    pub fn set_thread_headers(&mut self, account: &str, path: &str, headers: &[(u32, ThreadHeaders)]) -> Res<()> {
        if headers.is_empty() {
            return Ok(());
        }
        self.revisions.touch(account, path);
        let tx = self.conn.savepoint().map_err(sql)?;
        {
            let mut update = tx
                .prepare_cached(
                    "UPDATE messages SET message_id = ?4, parents = ?5, recipients = ?6 WHERE account = ?1 AND path = ?2 AND uid = ?3",
                )
                .map_err(sql)?;
            for (uid, h) in headers {
                update.execute(params![account, path, uid, h.message_id, h.parents.join(" "), h.recipients.join(" ")]).map_err(sql)?;
            }
        }
        tx.commit().map_err(sql)
    }

    /// Conversations d'un compte (lot U1), tous dossiers confondus (messages
    /// envoyés compris) : (dossier, UID, numéro de conversation) de chaque
    /// message en cache, du plus ancien au plus récent. `own` : adresses de
    /// l'utilisateur, en minuscules (voir `threads::group`). Calcul gardé tant
    /// que le compte n'a pas changé (relecture du lot U1) : la liste peut le
    /// redemander à chaque affichage.
    pub fn conversations(&mut self, account: &str, own: &HashSet<String>) -> Res<Conversations> {
        let revision = self.revisions.of_account(account);
        let mut own_sorted: Vec<String> = own.iter().cloned().collect();
        own_sorted.sort_unstable();
        if let Some(kept) = self.conversations.get(account) {
            if kept.revision == revision && kept.own == own_sorted {
                return Ok(Arc::clone(&kept.found));
            }
        }
        let found: Conversations = Arc::from(self.compute_conversations(account, own)?);
        self.conversations.insert(account.to_string(), KeptConversations { revision, own: own_sorted, found: Arc::clone(&found) });
        Ok(found)
    }

    fn compute_conversations(&self, account: &str, own: &HashSet<String>) -> Res<Vec<(String, u32, usize)>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT path, uid, subject, from_email, COALESCE(message_id, ''), COALESCE(parents, ''), COALESCE(recipients, '')
                 FROM messages WHERE account = ?1 ORDER BY date, path, uid",
            )
            .map_err(sql)?;
        let words = |s: String| s.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        let rows = stmt
            .query_map(params![account], |r| {
                let headers = ThreadHeaders { message_id: r.get(4)?, parents: words(r.get(5)?), recipients: words(r.get(6)?) };
                Ok(((r.get::<_, String>(0)?, r.get::<_, u32>(1)?), ThreadMessage { headers, subject: r.get(2)?, from_email: r.get(3)? }))
            })
            .map_err(sql)?;
        let (keys, messages): (Vec<(String, u32)>, Vec<ThreadMessage>) =
            rows.collect::<Result<Vec<_>, _>>().map_err(sql)?.into_iter().unzip();
        let numbers = crate::threads::group(&messages, own);
        Ok(keys.into_iter().zip(numbers).map(|((path, uid), n)| (path, uid, n)).collect())
    }

    /// Drapeaux relus sur le serveur : seuls les messages dont l'état a changé
    /// sont réécrits (le plus souvent : aucun), sans relire tout le dossier
    /// pour trois messages changés (audit P7).
    pub fn update_flags(&mut self, account: &str, path: &str, flags: &[(u32, Flags)]) -> Res<()> {
        if flags.is_empty() {
            return Ok(());
        }
        // Marques en attente du réseau : gardées jusqu'à leur envoi (lot RC2).
        let overlay = self.pending_overlay(account, path)?;
        let adjusted: Vec<(u32, Flags)>;
        let flags = if overlay.flags.is_empty() {
            flags
        } else {
            adjusted = flags
                .iter()
                .cloned()
                .map(|(uid, mut f)| {
                    overlay.apply(uid, &mut f);
                    (uid, f)
                })
                .collect();
            adjusted.as_slice()
        };
        let tx = self.conn.savepoint().map_err(sql)?;
        let mut changed = 0;
        {
            let mut update = tx
                .prepare_cached(
                    "UPDATE messages SET seen = ?4, flagged = ?5, answered = ?6, keywords = ?7
                     WHERE account = ?1 AND path = ?2 AND uid = ?3
                       AND (seen IS NOT ?4 OR flagged IS NOT ?5 OR answered IS NOT ?6 OR keywords IS NOT ?7)",
                )
                .map_err(sql)?;
            for (uid, f) in flags {
                changed +=
                    update.execute(params![account, path, uid, f.seen, f.flagged, f.answered, keywords::join(&f.keywords)]).map_err(sql)?;
            }
        }
        tx.commit().map_err(sql)?;
        if changed > 0 {
            self.revisions.touch(account, path);
        }
        Ok(())
    }

    /// Pose ou retire un flag localement : `\Seen`, `\Answered`, `\Flagged`,
    /// ou un mot-clé (lot ET) ; un autre drapeau système n'est pas gardé.
    pub fn set_flag(&mut self, account: &str, path: &str, uid: u32, flag: &str, on: bool) -> Res<()> {
        let column = if flag.eq_ignore_ascii_case("\\Seen") {
            "seen"
        } else if flag.eq_ignore_ascii_case("\\Answered") {
            "answered"
        } else if flag.eq_ignore_ascii_case("\\Flagged") {
            "flagged"
        } else if keywords::is_keyword(flag) {
            return self.set_keyword(account, path, uid, flag, on);
        } else {
            return Ok(());
        };
        let changed = self
            .conn
            .execute(
                &format!("UPDATE messages SET {column} = ?4 WHERE account = ?1 AND path = ?2 AND uid = ?3 AND {column} != ?4"),
                params![account, path, uid, on],
            )
            .map_err(sql)?;
        if changed > 0 {
            self.revisions.touch(account, path);
        }
        Ok(())
    }

    /// Ajoute ou retire un mot-clé d'un message du cache.
    fn set_keyword(&mut self, account: &str, path: &str, uid: u32, keyword: &str, on: bool) -> Res<()> {
        let stored: Option<String> = self
            .conn
            .query_row("SELECT keywords FROM messages WHERE account = ?1 AND path = ?2 AND uid = ?3", params![account, path, uid], |r| {
                r.get(0)
            })
            .optional()
            .map_err(sql)?;
        let Some(stored) = stored else { return Ok(()) };
        let mut list = keywords::split(&stored);
        if keywords::contains(&list, keyword) == on {
            return Ok(());
        }
        if on {
            list.push(keyword.to_string());
        } else {
            list.retain(|k| !k.eq_ignore_ascii_case(keyword));
        }
        let list = keywords::normalize(list.iter().map(String::as_str));
        self.conn
            .execute(
                "UPDATE messages SET keywords = ?4 WHERE account = ?1 AND path = ?2 AND uid = ?3",
                params![account, path, uid, keywords::join(&list)],
            )
            .map_err(sql)?;
        self.revisions.touch(account, path);
        Ok(())
    }

    pub fn is_seen(&self, account: &str, path: &str, uid: u32) -> Res<Option<bool>> {
        self.conn
            .query_row("SELECT seen FROM messages WHERE account = ?1 AND path = ?2 AND uid = ?3", params![account, path, uid], |r| {
                r.get::<_, bool>(0)
            })
            .optional()
            .map_err(sql)
    }

    /// Jusqu'à `limit` messages en cache, de rang supérieur à `after`, pas
    /// encore dans l'index plein texte (lot VT2) ou dont le document a été
    /// retiré par un déclencheur ; dans l'ordre des rangs, pour qu'un
    /// rattrapage ne relise pas à chaque tranche ce qu'il a déjà vu.
    pub fn index_pending(&self, after: i64, limit: usize) -> Res<Vec<IndexSource>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT m.account, m.path, m.uid, m.subject, m.from_name, m.from_email,
                        COALESCE(m.recipients, ''), COALESCE(b.to_list, ''), COALESCE(b.cc_list, ''),
                        b.html, b.ciphertext IS NOT NULL, m.rowid
                 FROM messages m
                 LEFT JOIN bodies b ON b.account = m.account AND b.path = m.path AND b.uid = m.uid
                 WHERE m.rowid > ?2
                   AND NOT EXISTS (SELECT 1 FROM search_docs d WHERE d.account = m.account AND d.path = m.path AND d.uid = m.uid)
                 ORDER BY m.rowid
                 LIMIT ?1",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![i64::try_from(limit).unwrap_or(i64::MAX), after], |r| {
                let (name, email): (String, String) = (r.get(4)?, r.get(5)?);
                let lists: [String; 3] = [r.get(6)?, r.get(7)?, r.get(8)?];
                let html: Option<String> = r.get(9)?;
                let encrypted: Option<bool> = r.get(10)?;
                Ok(IndexSource {
                    row: r.get(11)?,
                    account: r.get(0)?,
                    path: r.get(1)?,
                    uid: r.get(2)?,
                    subject: r.get(3)?,
                    sender: format!("{name} {email}"),
                    recipients: lists.iter().filter(|l| !l.is_empty()).map(String::as_str).collect::<Vec<_>>().join(" "),
                    html: html.filter(|_| encrypted != Some(true)),
                })
            })
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Ajoute des messages à l'index plein texte (lot VT2), en une
    /// transaction. Un message supprimé depuis sa lecture, ou dont le corps
    /// est arrivé entre-temps, est laissé de côté (repris au passage
    /// suivant). Rend le nombre de messages indexés.
    pub fn index_put(&mut self, entries: &[IndexEntry]) -> Res<usize> {
        let tx = self.conn.savepoint().map_err(sql)?;
        let mut done = 0;
        {
            let mut doc = tx
                .prepare_cached(
                    "INSERT INTO search_docs (account, path, uid)
                     SELECT ?1, ?2, ?3
                     WHERE EXISTS (SELECT 1 FROM messages WHERE account = ?1 AND path = ?2 AND uid = ?3)
                       AND EXISTS (SELECT 1 FROM bodies WHERE account = ?1 AND path = ?2 AND uid = ?3) = ?4
                     ON CONFLICT (account, path, uid) DO NOTHING",
                )
                .map_err(sql)?;
            let mut text = tx
                .prepare_cached("INSERT INTO search_text (rowid, subject, sender, recipients, body) VALUES (?1, ?2, ?3, ?4, ?5)")
                .map_err(sql)?;
            for e in entries {
                if doc.execute(params![e.account, e.path, e.uid, e.had_body]).map_err(sql)? == 0 {
                    continue;
                }
                let docid = tx.last_insert_rowid();
                text.execute(params![docid, e.subject, e.sender, e.recipients, e.body]).map_err(sql)?;
                done += 1;
            }
        }
        tx.commit().map_err(sql)?;
        Ok(done)
    }

    /// Messages indexés, et place de l'index plein texte en octets (`None`
    /// si `SQLite` ne sait pas la mesurer), pour le journal (lot VT2).
    pub fn index_stats(&self) -> Res<(i64, Option<i64>)> {
        let docs: i64 = self.conn.query_row("SELECT COUNT(*) FROM search_docs", params![], |r| r.get(0)).map_err(sql)?;
        let size = self
            .conn
            .query_row("SELECT SUM(pgsize) FROM dbstat WHERE name LIKE 'search_%'", params![], |r| r.get::<_, Option<i64>>(0))
            .ok()
            .flatten();
        Ok((docs, size))
    }

    /// Messages dont l'index contient `query` (syntaxe FTS5), pour les tests
    /// du lot VT2 ; la recherche elle-même est [`Cache::search_page`].
    #[cfg(test)]
    fn index_match(&self, query: &str) -> Res<Vec<(String, String, u32)>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT d.account, d.path, d.uid FROM search_text t JOIN search_docs d ON d.docid = t.rowid
                 WHERE search_text MATCH ?1 ORDER BY d.uid",
            )
            .map_err(sql)?;
        let rows = stmt.query_map(params![query], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Ce que le filtre des indésirables lit d'un message (lot SP2) ; `None`
    /// s'il n'est pas en cache.
    pub fn spam_source(&self, account: &str, path: &str, uid: u32) -> Res<Option<SpamSource>> {
        self.conn
            .prepare_cached(
                "SELECT m.subject, m.from_email, m.preview, m.message_id,
                        b.html, b.ciphertext IS NOT NULL, COALESCE(b.sender_check, ''), COALESCE(b.signature, '')
                 FROM messages m
                 LEFT JOIN bodies b ON b.account = m.account AND b.path = m.path AND b.uid = m.uid
                 WHERE m.account = ?1 AND m.path = ?2 AND m.uid = ?3",
            )
            .map_err(sql)?
            .query_row(params![account, path, uid], |r| {
                let message_id: Option<String> = r.get(3)?;
                let message_id = message_id.filter(|id| !id.is_empty() && id != "-");
                let html: Option<String> = r.get(4)?;
                let encrypted: Option<bool> = r.get(5)?;
                let signature: String = r.get(7)?;
                Ok(SpamSource {
                    key: message_id.clone().unwrap_or_else(|| format!("{path}/{uid}")),
                    message_id,
                    subject: r.get(0)?,
                    from_email: r.get(1)?,
                    html: html.filter(|_| encrypted != Some(true)),
                    preview: r.get(2)?,
                    sender_check: r.get(6)?,
                    verified_signature: signature.contains("\"verdict\":\"verified\""),
                })
            })
            .optional()
            .map_err(sql)
    }

    /// Apprend un signalement (lot SP2) : `spam` vrai pour un indésirable. Un
    /// message déjà appris dans l'autre sens est d'abord retiré de ce qu'il
    /// avait appris ; dans le même sens, rien ne change. Rend vrai si le
    /// modèle a changé.
    pub fn spam_learn(&mut self, account: &str, key: &str, spam: bool, tokens: &[String]) -> Res<bool> {
        let tx = self.conn.savepoint().map_err(sql)?;
        let previous: Option<(bool, String)> = tx
            .query_row("SELECT spam, tokens FROM spam_trained WHERE account = ?1 AND message_key = ?2", params![account, key], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(sql)?;
        if previous.as_ref().is_some_and(|(was, _)| *was == spam) {
            return Ok(false);
        }
        {
            let mut forget = tx
                .prepare_cached("UPDATE spam_tokens SET spam = MAX(spam - ?2, 0), ham = MAX(ham - (1 - ?2), 0) WHERE token = ?1")
                .map_err(sql)?;
            if let Some((was, old)) = &previous {
                for token in old.lines() {
                    forget.execute(params![token, i64::from(*was)]).map_err(sql)?;
                }
            }
            let mut learn = tx
                .prepare_cached(
                    "INSERT INTO spam_tokens (token, spam, ham) VALUES (?1, ?2, 1 - ?2)
                     ON CONFLICT (token) DO UPDATE SET spam = spam + ?2, ham = ham + (1 - ?2)",
                )
                .map_err(sql)?;
            for token in tokens {
                learn.execute(params![token, i64::from(spam)]).map_err(sql)?;
            }
        }
        tx.execute(
            "INSERT INTO spam_trained (account, message_key, spam, tokens) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (account, message_key) DO UPDATE SET spam = excluded.spam, tokens = excluded.tokens",
            params![account, key, spam, tokens.join("\n")],
        )
        .map_err(sql)?;
        // Modèle borné : au-delà, les jetons vus une seule fois sont oubliés.
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM spam_tokens", params![], |r| r.get(0)).map_err(sql)?;
        if count > SPAM_MAX_TOKENS {
            tx.execute("DELETE FROM spam_tokens WHERE spam + ham <= 1", params![]).map_err(sql)?;
        }
        tx.execute("DELETE FROM spam_tokens WHERE spam = 0 AND ham = 0", params![]).map_err(sql)?;
        tx.commit().map_err(sql)?;
        Ok(true)
    }

    /// Oublie le signalement d'un message (« Annuler », lot SP1) : retiré
    /// exactement de ce qu'il avait appris. Rend vrai s'il était appris.
    pub fn spam_unlearn(&mut self, account: &str, key: &str) -> Res<bool> {
        let tx = self.conn.savepoint().map_err(sql)?;
        let previous: Option<(bool, String)> = tx
            .query_row("SELECT spam, tokens FROM spam_trained WHERE account = ?1 AND message_key = ?2", params![account, key], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(sql)?;
        let Some((was, old)) = previous else { return Ok(false) };
        {
            let mut forget = tx
                .prepare_cached("UPDATE spam_tokens SET spam = MAX(spam - ?2, 0), ham = MAX(ham - (1 - ?2), 0) WHERE token = ?1")
                .map_err(sql)?;
            for token in old.lines() {
                forget.execute(params![token, i64::from(was)]).map_err(sql)?;
            }
        }
        tx.execute("DELETE FROM spam_trained WHERE account = ?1 AND message_key = ?2", params![account, key]).map_err(sql)?;
        tx.execute("DELETE FROM spam_tokens WHERE spam = 0 AND ham = 0", params![]).map_err(sql)?;
        tx.commit().map_err(sql)?;
        Ok(true)
    }

    /// Message déjà appris, dans un sens ou dans l'autre (lot SP2 : le
    /// démarrage à partir des dossiers ne revient jamais sur un signalement).
    pub fn spam_known(&self, account: &str, key: &str) -> Res<bool> {
        self.conn
            .prepare_cached("SELECT 1 FROM spam_trained WHERE account = ?1 AND message_key = ?2")
            .map_err(sql)?
            .exists(params![account, key])
            .map_err(sql)
    }

    /// Tous les signalements appris (sauvegarde, lot SP2).
    pub fn spam_trained(&self) -> Res<Vec<SpamTrained>> {
        let mut stmt = self.conn.prepare("SELECT account, message_key, spam, tokens FROM spam_trained ORDER BY rowid").map_err(sql)?;
        let rows = stmt
            .query_map(params![], |r| {
                let tokens: String = r.get(3)?;
                Ok(SpamTrained {
                    account: r.get(0)?,
                    key: r.get(1)?,
                    spam: r.get(2)?,
                    tokens: tokens.lines().map(str::to_string).collect(),
                })
            })
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Remplace l'apprentissage par celui d'une sauvegarde (lot SP2), d'un
    /// seul bloc : les comptes des jetons sont recalculés à partir des
    /// signalements, et le modèle reste borné à `SPAM_MAX_TOKENS` jetons
    /// pendant l'import, même pour une sauvegarde modifiée.
    pub fn spam_replace(&mut self, rows: &[SpamTrained]) -> Res<()> {
        self.spam_replace_within(rows, SPAM_MAX_TOKENS)
    }

    /// Signalements importés entre deux vérifications de la borne du modèle.
    const SPAM_PRUNE_EVERY: usize = 1000;

    fn spam_replace_within(&mut self, rows: &[SpamTrained], max_tokens: i64) -> Res<()> {
        let tx = self.conn.savepoint().map_err(sql)?;
        let prune = |tx: &rusqlite::Savepoint<'_>| -> Res<()> {
            let count: i64 = tx.query_row("SELECT COUNT(*) FROM spam_tokens", params![], |r| r.get(0)).map_err(sql)?;
            if count > max_tokens {
                tx.execute("DELETE FROM spam_tokens WHERE spam + ham <= 1", params![]).map_err(sql)?;
            }
            Ok(())
        };
        tx.execute_batch("DELETE FROM spam_tokens; DELETE FROM spam_trained;").map_err(sql)?;
        {
            let mut learn = tx
                .prepare_cached(
                    "INSERT INTO spam_tokens (token, spam, ham) VALUES (?1, ?2, 1 - ?2)
                     ON CONFLICT (token) DO UPDATE SET spam = spam + ?2, ham = ham + (1 - ?2)",
                )
                .map_err(sql)?;
            let mut trained = tx
                .prepare_cached(
                    "INSERT INTO spam_trained (account, message_key, spam, tokens) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (account, message_key) DO NOTHING",
                )
                .map_err(sql)?;
            for (n, row) in rows.iter().enumerate() {
                if n > 0 && n % Self::SPAM_PRUNE_EVERY == 0 {
                    prune(&tx)?;
                }
                if trained.execute(params![row.account, row.key, row.spam, row.tokens.join("\n")]).map_err(sql)? == 0 {
                    continue;
                }
                for token in &row.tokens {
                    learn.execute(params![token, i64::from(row.spam)]).map_err(sql)?;
                }
            }
        }
        prune(&tx)?;
        tx.commit().map_err(sql)
    }

    /// Les `limit` messages les plus récents d'un dossier, lus seulement si
    /// `seen_only` (lot SP2 : démarrage à partir des dossiers existants).
    pub fn recent_uids(&self, account: &str, path: &str, seen_only: bool, limit: usize) -> Res<Vec<u32>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT uid FROM messages WHERE account = ?1 AND path = ?2 AND (?3 = 0 OR seen = 1)
                 ORDER BY date DESC LIMIT ?4",
            )
            .map_err(sql)?;
        let rows =
            stmt.query_map(params![account, path, seen_only, i64::try_from(limit).unwrap_or(i64::MAX)], |r| r.get(0)).map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Messages appris comme indésirables, et comme légitimes (lot SP2).
    pub fn spam_totals(&self) -> Res<(u32, u32)> {
        self.conn
            .query_row("SELECT COALESCE(SUM(spam), 0), COALESCE(SUM(1 - spam), 0) FROM spam_trained", params![], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })
            .map(|(s, h)| (u32::try_from(s).unwrap_or(u32::MAX), u32::try_from(h).unwrap_or(u32::MAX)))
            .map_err(sql)
    }

    /// Compte de chacun des jetons dans le modèle (lot SP3), dans l'ordre donné.
    pub fn spam_counts(&self, tokens: &[String]) -> Res<Vec<crate::spam::TokenCount>> {
        let mut stmt = self.conn.prepare_cached("SELECT spam, ham FROM spam_tokens WHERE token = ?1").map_err(sql)?;
        tokens
            .iter()
            .map(|token| {
                stmt.query_row(params![token], |r| {
                    Ok(crate::spam::TokenCount {
                        spam: u32::try_from(r.get::<_, i64>(0)?).unwrap_or(0),
                        ham: u32::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
                    })
                })
                .optional()
                .map(Option::unwrap_or_default)
                .map_err(sql)
            })
            .collect()
    }

    /// Oublie tout l'apprentissage du filtre des indésirables (lot SP2).
    pub fn spam_forget(&mut self) -> Res<()> {
        self.conn.execute_batch("DELETE FROM spam_tokens; DELETE FROM spam_trained;").map_err(sql)
    }

    /// Adresse à qui l'utilisateur a déjà écrit, depuis n'importe quel compte
    /// (lot SP3 : jamais classée indésirable).
    pub fn written_to(&self, email: &str) -> Res<bool> {
        self.conn
            .prepare_cached("SELECT 1 FROM collected_addresses WHERE key = ?1 AND sent > 0")
            .map_err(sql)?
            .exists(params![email.trim().to_lowercase()])
            .map_err(sql)
    }

    /// Plusieurs suppressions en une seule transaction.
    pub fn delete_messages(&mut self, account: &str, path: &str, uids: &[u32]) -> Res<()> {
        if uids.is_empty() {
            return Ok(());
        }
        self.revisions.touch(account, path);
        let tx = self.conn.savepoint().map_err(sql)?;
        {
            let mut messages = tx.prepare_cached("DELETE FROM messages WHERE account = ?1 AND path = ?2 AND uid = ?3").map_err(sql)?;
            let mut bodies = tx.prepare_cached("DELETE FROM bodies WHERE account = ?1 AND path = ?2 AND uid = ?3").map_err(sql)?;
            for uid in uids {
                messages.execute(params![account, path, uid]).map_err(sql)?;
                bodies.execute(params![account, path, uid]).map_err(sql)?;
            }
        }
        tx.commit().map_err(sql)?;
        for uid in uids {
            let r = ImapRef { account: account.to_string(), mailbox: path.to_string(), uid: *uid };
            if let Some(id) = self.reverse.remove(&r) {
                self.ids.remove(&id);
            }
        }
        Ok(())
    }

    pub fn delete_message(&mut self, account: &str, path: &str, uid: u32) -> Res<()> {
        self.revisions.touch(account, path);
        let tx = self.conn.savepoint().map_err(sql)?;
        for table in ["messages", "bodies"] {
            tx.execute(&format!("DELETE FROM {table} WHERE account = ?1 AND path = ?2 AND uid = ?3"), params![account, path, uid])
                .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        let r = ImapRef { account: account.to_string(), mailbox: path.to_string(), uid };
        if let Some(id) = self.reverse.remove(&r) {
            self.ids.remove(&id);
        }
        Ok(())
    }

    pub fn header(&self, account: &str, path: &str, uid: u32) -> Res<Option<Header>> {
        self.conn
            .query_row(
                "SELECT uid, from_name, from_email, subject, preview, date, seen, flagged, answered, attachments, keywords
                 FROM messages WHERE account = ?1 AND path = ?2 AND uid = ?3",
                params![account, path, uid],
                |r| {
                    Ok(Header {
                        uid: r.get(0)?,
                        from_name: r.get(1)?,
                        from_email: r.get(2)?,
                        subject: r.get(3)?,
                        preview: r.get(4)?,
                        date: r.get(5)?,
                        flags: Flags {
                            seen: r.get(6)?,
                            flagged: r.get(7)?,
                            answered: r.get(8)?,
                            keywords: keywords::split(&r.get::<_, String>(10)?),
                        },
                        has_attachments: r.get(9)?,
                        thread: None,
                    })
                },
            )
            .optional()
            .map_err(sql)
    }

    /// Exécute `write` en une seule transaction (audit P7 : une synchronisation
    /// écrivait en cinq ou six transactions) ; tout est annulé si elle échoue.
    /// Les écritures de `Cache` y deviennent des points de sauvegarde
    /// (`savepoint`), qui s'imbriquent.
    ///
    /// # Errors
    ///
    /// Erreur de `write`, ou de la base (début ou validation).
    pub fn atomically<T>(&mut self, write: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        // Transaction restée ouverte par une panique (verrou empoisonné, puis
        // repris) : annulée avant d'en commencer une autre.
        if !self.conn.is_autocommit() {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
        self.conn.execute_batch("BEGIN IMMEDIATE").map_err(sql)?;
        match write(self) {
            Ok(value) => {
                self.conn.execute_batch("COMMIT").map_err(sql)?;
                Ok(value)
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// Version de la liste du dossier (voir `Revisions`) : égale à celle
    /// d'une lecture précédente si `list` rendrait la même chose.
    pub fn revision(&self, account: &str, path: &str) -> u64 {
        self.revisions.of(account, path)
    }

    /// Messages d'un dossier, du plus récent au plus ancien, avec leurs identifiants.
    pub fn list(&mut self, account: &str, path: &str) -> Res<Vec<MessageSummary>> {
        let headers: Vec<Header> = {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT uid, from_name, from_email, subject, preview, date, seen, flagged, answered, attachments, keywords
                     FROM messages WHERE account = ?1 AND path = ?2 ORDER BY date DESC, uid DESC",
                )
                .map_err(sql)?;
            let rows = stmt
                .query_map(params![account, path], |r| {
                    Ok(Header {
                        uid: r.get(0)?,
                        from_name: r.get(1)?,
                        from_email: r.get(2)?,
                        subject: r.get(3)?,
                        preview: r.get(4)?,
                        date: r.get(5)?,
                        flags: Flags {
                            seen: r.get(6)?,
                            flagged: r.get(7)?,
                            answered: r.get(8)?,
                            keywords: keywords::split(&r.get::<_, String>(10)?),
                        },
                        has_attachments: r.get(9)?,
                        thread: None,
                    })
                })
                .map_err(sql)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql)?
        };
        Ok(headers.into_iter().map(|h| self.summary(account, path, h)).collect())
    }

    /// Message complet si son corps est déjà en cache (lecture hors ligne).
    pub fn message(&self, id: MessageId) -> Res<Option<Message>> {
        let Some(r) = self.imap_ref(id) else { return Ok(None) };
        let header = self.header(&r.account, &r.mailbox, r.uid)?;
        let body = self.body(&r.account, &r.mailbox, r.uid)?;
        let (Some(h), Some((to, html))) = (header, body) else { return Ok(None) };
        let extra = self.body_extra(&r.account, &r.mailbox, r.uid)?;
        // Corps mis en cache par une version antérieure : on le relira du serveur.
        if extra.message_id.is_empty() {
            return Ok(None);
        }
        // Message chiffré gardé par les lots D1 et D2 comme une pièce `smime.p7m` :
        // à examiner de nouveau, pour le déchiffrer (lot D3a).
        let old_encrypted =
            extra.signature == UNSIGNED && extra.attachments.iter().any(|a| a.content_type.to_ascii_lowercase().contains("pkcs7-mime"));
        Ok(Some(Message {
            summary: MessageSummary {
                id,
                folder_id: format!("{}:{}", r.account, r.mailbox),
                account_id: r.account,
                from_name: h.from_name,
                from_email: h.from_email,
                subject: h.subject,
                preview: h.preview,
                date: h.date,
                flags: h.flags,
                has_attachments: h.has_attachments,
                uid: r.uid,
            },
            to,
            body_html: html,
            to_list: extra.to_list,
            cc_list: extra.cc_list,
            to_names: extra.to_names,
            cc_names: extra.cc_names,
            reply_to: extra.reply_to,
            message_id: if extra.message_id == "-" { String::new() } else { extra.message_id },
            references: extra.references,
            // Partie `smime.p7s` des corps gardés au début du lot D1 : montrée
            // par la barre de signature, pas comme pièce jointe.
            attachments: if matches!(extra.signature.as_str(), "" | UNSIGNED) {
                extra.attachments
            } else {
                extra.attachments.into_iter().filter(|a| !crate::smime::is_signature_part(&a.content_type)).collect()
            },
            images_allowed: extra.images_allowed,
            body_simple: String::new(),
            body_text: String::new(),
            signature: match extra.signature.as_str() {
                _ if old_encrypted => NOT_EXAMINED.to_string(),
                UNSIGNED => String::new(),
                "" => NOT_EXAMINED.to_string(),
                _ => extra.signature,
            },
            encryption: String::new(),
            sender_check: extra.sender_check,
            sender_verified: extra.sender_verified,
            receipt_to: extra.receipt_to,
            receipt_check: extra.receipt_check,
            unsubscribe: extra.unsubscribe,
            unsubscribe_to: extra.unsubscribe_to,
        }))
    }

    /// Recherche locale (hors connexion), plus récents d'abord : la première
    /// page de [`Cache::search_page`], sans la suite (tests).
    #[cfg(test)]
    fn search(&mut self, query: &SearchQuery, limit: usize) -> Res<Vec<MessageSummary>> {
        self.search_page(query, None, limit).map(|page| page.results)
    }

    /// Recherche locale (hors connexion), plus récents d'abord, par pages de
    /// `limit` messages au plus, après `after` (lot VT3 ; critères de
    /// [`SearchQuery`], lot E7). Un mot est cherché dans l'objet,
    /// l'expéditeur et l'aperçu (n'importe où dans le texte, comme avant), et
    /// dans l'index plein texte (lot VT2), qui couvre aussi les destinataires
    /// et le corps des messages en cache (début de mot, accents ignorés) ;
    /// `à:` dans les destinataires. Les dates sont des jours à l'heure locale.
    pub fn search_page(&mut self, query: &SearchQuery, after: Option<SearchCursor>, limit: usize) -> Res<LocalSearch> {
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        let mut conditions = search_conditions(query, &mut values);
        if conditions.is_empty() {
            return Ok(LocalSearch::default());
        }
        // Les mots ne sont cherchés dans le corps que s'il est en cache : le
        // nombre de messages sans corps est dit à la première page.
        let without_body =
            if after.is_none() && !(query.words.is_empty() && query.excluded.is_empty()) { self.count_all_without_body()? } else { 0 };
        // Suite d'une page : après le dernier message rendu (date, puis rang).
        if let Some(cursor) = after {
            let (d, r) = (bind(cursor.date.into(), &mut values), bind(cursor.row.into(), &mut values));
            conditions.push(format!("(m.date < {d} OR (m.date = {d} AND m.rowid < {r}))"));
        }
        let mut rows = self.search_rows(&conditions, values, limit)?;
        let next = if rows.len() > limit {
            rows.truncate(limit);
            rows.last().map(|(_, _, h, row)| SearchCursor { date: h.date, row: *row })
        } else {
            None
        };
        let results = rows.into_iter().map(|(account, path, h, _)| self.summary(&account, &path, h)).collect();
        Ok(LocalSearch { results, next, without_body })
    }

    /// Messages trouvés par les conditions d'une recherche, plus récents
    /// d'abord : `limit` plus un au plus (le dernier dit s'il y a une suite),
    /// avec le dossier, le compte et le rang de chacun.
    fn search_rows(
        &self,
        conditions: &[String],
        mut values: Vec<rusqlite::types::Value>,
        limit: usize,
    ) -> Res<Vec<(String, String, Header, i64)>> {
        // Un de plus que la page : dit s'il y a une suite.
        let limit_param = bind(i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX).into(), &mut values);
        let sql_text = format!(
            "SELECT m.account, m.path, m.uid, m.from_name, m.from_email, m.subject, m.preview, m.date, m.seen, m.flagged,
                    m.answered, m.attachments, m.keywords, m.rowid
             FROM messages m WHERE {} ORDER BY m.date DESC, m.rowid DESC LIMIT {limit_param}",
            conditions.join(" AND "),
        );
        let rows: Vec<(String, String, Header, i64)> = {
            let mut stmt = self.conn.prepare(&sql_text).map_err(sql)?;
            let mapped = stmt
                .query_map(rusqlite::params_from_iter(values.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        Header {
                            uid: r.get(2)?,
                            from_name: r.get(3)?,
                            from_email: r.get(4)?,
                            subject: r.get(5)?,
                            preview: r.get(6)?,
                            date: r.get(7)?,
                            flags: Flags {
                                seen: r.get(8)?,
                                flagged: r.get(9)?,
                                answered: r.get(10)?,
                                keywords: keywords::split(&r.get::<_, String>(12)?),
                            },
                            has_attachments: r.get(11)?,
                            thread: None,
                        },
                        r.get::<_, i64>(13)?,
                    ))
                })
                .map_err(sql)?;
            mapped.collect::<Result<Vec<_>, _>>().map_err(sql)?
        };
        Ok(rows)
    }

    /// Recherche de l'accès MCP (lot MCP1) : critères de `query` (vides :
    /// les messages les plus récents), dans les comptes `accounts` seulement
    /// et, si `folder` est donné, dans ce dossier. Rend au plus `limit`
    /// messages, plus récents d'abord, et dit s'il y en a d'autres.
    ///
    /// # Errors
    /// Erreur de la base.
    pub(crate) fn search_scoped(
        &mut self,
        query: &SearchQuery,
        accounts: &[String],
        folder: Option<&str>,
        limit: usize,
    ) -> Res<(Vec<MessageSummary>, bool)> {
        if accounts.is_empty() || limit == 0 {
            return Ok((Vec::new(), false));
        }
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        let mut conditions = search_conditions(query, &mut values);
        let listed: Vec<String> = accounts.iter().map(|a| bind(a.clone().into(), &mut values)).collect();
        conditions.push(format!("m.account IN ({})", listed.join(", ")));
        if let Some(path) = folder {
            let p = bind(path.to_owned().into(), &mut values);
            conditions.push(format!("m.path = {p}"));
        }
        let mut rows = self.search_rows(&conditions, values, limit)?;
        let more = rows.len() > limit;
        rows.truncate(limit);
        let found = rows.into_iter().map(|(account, path, h, _)| self.summary(&account, &path, h)).collect();
        Ok((found, more))
    }

    /// Messages en cache dont le corps ne l'est pas (lot VT3) : la recherche
    /// n'y trouve un mot que dans l'objet, l'expéditeur ou les destinataires.
    fn count_all_without_body(&self) -> Res<u64> {
        let n: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM messages m
                 WHERE NOT EXISTS (SELECT 1 FROM bodies b WHERE b.account = m.account AND b.path = m.path AND b.uid = m.uid)",
                params![],
                |r| r.get(0),
            )
            .map_err(sql)?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// Ligne de liste pour un en-tête, avec son identifiant.
    pub fn summary(&mut self, account: &str, path: &str, h: Header) -> MessageSummary {
        let id = self.id_for(ImapRef { account: account.to_string(), mailbox: path.to_string(), uid: h.uid });
        MessageSummary {
            id,
            folder_id: format!("{account}:{path}"),
            account_id: account.to_string(),
            from_name: h.from_name,
            from_email: h.from_email,
            subject: h.subject,
            preview: h.preview,
            date: h.date,
            flags: h.flags,
            has_attachments: h.has_attachments,
            uid: h.uid,
        }
    }

    // ------------------------------------------------------------ journal des déplacements

    pub fn journal_save(&mut self, row: &JournalRow) -> Res<()> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO move_journal (key, account, mailbox, uid, target, message_id, copied)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    i64::try_from(row.key).unwrap_or(i64::MAX),
                    row.source.account,
                    row.source.mailbox,
                    row.source.uid,
                    row.target,
                    row.message_id.clone().unwrap_or_default(),
                    row.copied
                ],
            )
            .map_err(sql)?;
        Ok(())
    }

    pub fn journal_remove(&mut self, key: u64) -> Res<()> {
        self.conn.execute("DELETE FROM move_journal WHERE key = ?1", params![i64::try_from(key).unwrap_or(i64::MAX)]).map_err(sql)?;
        Ok(())
    }

    pub fn journal_rows(&self) -> Res<Vec<JournalRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, account, mailbox, uid, target, message_id, copied FROM move_journal ORDER BY key")
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![], |r| {
                let message_id: String = r.get(5)?;
                Ok(JournalRow {
                    key: u64::try_from(r.get::<_, i64>(0)?).unwrap_or_default(),
                    source: ImapRef { account: r.get(1)?, mailbox: r.get(2)?, uid: r.get(3)? },
                    target: r.get(4)?,
                    message_id: Some(message_id).filter(|m| !m.is_empty()),
                    copied: r.get(6)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    // ------------------------------------------------------------ actions hors connexion

    pub fn pending_push(&mut self, a: &PendingAction) -> Res<()> {
        let uids: Vec<String> = a.uids.iter().map(u32::to_string).collect();
        self.conn
            .execute(
                "INSERT INTO pending_actions (kind, account, mailbox, uids, arg, value)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![a.kind, a.account, a.mailbox, uids.join(","), a.arg, a.value],
            )
            .map_err(sql)?;
        Ok(())
    }

    pub fn pending_actions(&self) -> Res<Vec<PendingAction>> {
        let mut stmt =
            self.conn.prepare("SELECT id, kind, account, mailbox, uids, arg, value FROM pending_actions ORDER BY id").map_err(sql)?;
        let rows = stmt
            .query_map(params![], |r| {
                let uids: String = r.get(4)?;
                Ok(PendingAction {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    account: r.get(2)?,
                    mailbox: r.get(3)?,
                    uids: uids.split(',').filter_map(|u| u.parse().ok()).collect(),
                    arg: r.get(5)?,
                    value: r.get(6)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Actions en attente sur un dossier, telles que le cache doit les montrer.
    fn pending_overlay(&self, account: &str, path: &str) -> Res<PendingOverlay> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT kind, uids, arg, value FROM pending_actions WHERE account = ?1 AND mailbox = ?2 ORDER BY id")
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![account, path], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, bool>(3)?))
            })
            .map_err(sql)?;
        let mut overlay = PendingOverlay::default();
        for row in rows {
            let (kind, uids, arg, value) = row.map_err(sql)?;
            let uids = uids.split(',').filter_map(|u| u.parse::<u32>().ok());
            match kind.as_str() {
                "move" => overlay.moved.extend(uids),
                "flag" => overlay.flags.extend(uids.map(|u| (u, arg.clone(), value))),
                _ => {}
            }
        }
        Ok(overlay)
    }

    pub fn pending_remove(&mut self, id: i64) -> Res<()> {
        self.conn.execute("DELETE FROM pending_actions WHERE id = ?1", params![id]).map_err(sql)?;
        Ok(())
    }

    /// Met en attente la copie d'un message envoyé (dossier « Éléments envoyés »).
    pub fn sent_push(&mut self, copy: &PendingSent) -> Res<()> {
        self.conn
            .execute(
                "INSERT INTO pending_sent (account, mailbox, date, raw) VALUES (?1, ?2, ?3, ?4)",
                params![copy.account, copy.mailbox, copy.date, copy.raw],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Copies de messages envoyés en attente, dans l'ordre d'envoi.
    pub fn sent_pending(&self) -> Res<Vec<PendingSent>> {
        let mut stmt = self.conn.prepare("SELECT id, account, mailbox, date, raw FROM pending_sent ORDER BY id").map_err(sql)?;
        let rows = stmt
            .query_map(params![], |r| {
                Ok(PendingSent { id: r.get(0)?, account: r.get(1)?, mailbox: r.get(2)?, date: r.get(3)?, raw: r.get(4)? })
            })
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    pub fn sent_remove(&mut self, id: i64) -> Res<()> {
        self.conn.execute("DELETE FROM pending_sent WHERE id = ?1", params![id]).map_err(sql)?;
        Ok(())
    }

    /// Dépose un message dans la boîte d'envoi (lot BE1) ; rend son numéro,
    /// ou `None` si un message de même clé d'envoi y attend déjà (le même
    /// message envoyé deux fois).
    pub fn outbox_put(&mut self, entry: &OutboxEntry<'_>) -> Res<Option<i64>> {
        if !entry.send_key.is_empty() {
            let queued: bool = self
                .conn
                .query_row("SELECT EXISTS (SELECT 1 FROM outbox WHERE send_key = ?1)", params![entry.send_key], |r| r.get(0))
                .map_err(sql)?;
            if queued {
                return Ok(None);
            }
        }
        self.conn
            .execute(
                "INSERT INTO outbox (account, send_key, state, due_at, origin, data) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![entry.account, entry.send_key, entry.state.as_str(), entry.due_at, entry.origin, entry.data],
            )
            .map_err(sql)?;
        Ok(Some(self.conn.last_insert_rowid()))
    }

    /// Liste « À envoyer » : messages programmés, ceux qui attendent un nouvel
    /// essai (lot BE2) et ceux en cours d'envoi (lot BE3), du plus proche au
    /// plus lointain.
    pub fn outbox_scheduled(&self) -> Res<Vec<OutboxRow>> {
        let mut stmt = self
            .conn
            .prepare(&format!("SELECT {OUTBOX_COLUMNS} FROM outbox WHERE state IN ('scheduled', 'retry', 'sending') ORDER BY due_at, id"))
            .map_err(sql)?;
        let rows = stmt.query_map(params![], outbox_row).map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Confie à l'appelant le prochain message à envoyer à `now` (retenu ou
    /// programmé, le plus en retard d'abord) : il passe à l'état « en cours »,
    /// et n'est donc ni annulable ni rendu une seconde fois. Rendu avec l'état
    /// qu'il avait. `None` s'il n'y en a pas.
    pub fn outbox_claim(&mut self, now: i64) -> Res<Option<OutboxRow>> {
        let tx = self.conn.savepoint().map_err(sql)?;
        let row = tx
            .query_row(
                &format!(
                    "SELECT {OUTBOX_COLUMNS} FROM outbox
                     WHERE state IN ('held', 'scheduled', 'retry') AND due_at <= ?1 ORDER BY due_at, id LIMIT 1"
                ),
                params![now],
                outbox_row,
            )
            .optional()
            .map_err(sql)?;
        if let Some(row) = &row {
            tx.execute("UPDATE outbox SET state = 'sending' WHERE id = ?1", params![row.id]).map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        Ok(row)
    }

    /// Contenu de la boîte d'envoi pour le journal (lot BE1, mesure) : par
    /// état, le nombre de messages et la plus proche heure d'envoi.
    pub fn outbox_summary(&self) -> Res<Vec<(String, i64, i64)>> {
        let mut stmt = self.conn.prepare("SELECT state, COUNT(*), MIN(due_at) FROM outbox GROUP BY state ORDER BY state").map_err(sql)?;
        let rows = stmt.query_map(params![], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Heure du prochain message à envoyer (retenu ou programmé), en secondes Unix.
    pub fn outbox_next_due(&self) -> Res<Option<i64>> {
        self.conn
            .query_row("SELECT MIN(due_at) FROM outbox WHERE state IN ('held', 'scheduled', 'retry')", params![], |r| r.get(0))
            .map_err(sql)
    }

    /// Retire un message programmé et le rend (pour le modifier ou le
    /// supprimer) ; `None` s'il n'y est plus, ou s'il est déjà confié à un fil
    /// d'envoi : jamais rendu deux fois.
    pub fn outbox_take(&mut self, id: i64) -> Res<Option<OutboxRow>> {
        self.outbox_remove("id = ?1 AND state IN ('scheduled', 'retry')", &id)
    }

    /// Annule l'envoi retenu de clé `send_key` et le rend ; `None` s'il est
    /// déjà confié à un fil d'envoi, ou inconnu. La décision est prise sous le
    /// même verrou que [`Cache::outbox_claim`] : un envoi n'est jamais à la
    /// fois annulé et envoyé.
    pub fn outbox_cancel(&mut self, send_key: &str) -> Res<Option<OutboxRow>> {
        if send_key.is_empty() {
            return Ok(None);
        }
        self.outbox_remove("send_key = ?1 AND state = 'held'", &send_key)
    }

    /// Retire et rend le message désigné par `filter` (une condition SQL
    /// écrite ici, jamais reçue de l'extérieur) et son paramètre.
    fn outbox_remove(&mut self, filter: &'static str, param: &dyn rusqlite::ToSql) -> Res<Option<OutboxRow>> {
        let tx = self.conn.savepoint().map_err(sql)?;
        let row = tx
            .query_row(&format!("SELECT {OUTBOX_COLUMNS} FROM outbox WHERE {filter} LIMIT 1"), params![param], outbox_row)
            .optional()
            .map_err(sql)?;
        if let Some(row) = &row {
            tx.execute("DELETE FROM outbox WHERE id = ?1", params![row.id]).map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        Ok(row)
    }

    /// Change l'heure d'envoi d'un message programmé, ou d'un nouvel essai
    /// (lot BE2) ; `false` s'il n'y est plus.
    pub fn outbox_reschedule(&mut self, id: i64, due_at: i64) -> Res<bool> {
        let changed =
            self.conn.execute("UPDATE outbox SET due_at = ?2 WHERE id = ?1 AND state IN ('scheduled', 'retry')", params![id, due_at]);
        Ok(changed.map_err(sql)? > 0)
    }

    /// Après un échec passager (lot BE2) : nouvel essai à `due_at`, un essai
    /// de plus compté, avec la raison de l'échec.
    pub fn outbox_retry(&mut self, id: i64, due_at: i64, error: &str) -> Res<()> {
        self.conn
            .execute(
                "UPDATE outbox SET state = 'retry', due_at = ?2, attempts = attempts + 1, last_error = ?3 WHERE id = ?1",
                params![id, due_at, error],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Échec définitif (lot BE2) : le message attend que la fenêtre principale
    /// le rende à la rédaction ([`Cache::outbox_take_failed`]).
    pub fn outbox_fail(&mut self, id: i64, error: &str) -> Res<()> {
        self.conn.execute("UPDATE outbox SET state = 'failed', last_error = ?2 WHERE id = ?1", params![id, error]).map_err(sql)?;
        Ok(())
    }

    /// Retire et rend les messages en échec définitif (lot BE2), pour les
    /// rendre à la rédaction : chacun une seule fois.
    pub fn outbox_take_failed(&mut self) -> Res<Vec<OutboxRow>> {
        let tx = self.conn.savepoint().map_err(sql)?;
        let rows = {
            let mut stmt = tx.prepare(&format!("SELECT {OUTBOX_COLUMNS} FROM outbox WHERE state = 'failed' ORDER BY id")).map_err(sql)?;
            let rows = stmt.query_map(params![], outbox_row).map_err(sql)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql)?
        };
        tx.execute("DELETE FROM outbox WHERE state = 'failed'", params![]).map_err(sql)?;
        tx.commit().map_err(sql)?;
        Ok(rows)
    }

    /// Réseau revenu (lot BE2) : les nouveaux essais partent sans attendre leur heure.
    pub fn outbox_retry_now(&mut self, now: i64) -> Res<bool> {
        let changed = self.conn.execute("UPDATE outbox SET due_at = ?1 WHERE state = 'retry' AND due_at > ?1", params![now]);
        Ok(changed.map_err(sql)? > 0)
    }

    /// Retire un message dont l'envoi est terminé (parti, ou rendu à la rédaction).
    pub fn outbox_done(&mut self, id: i64) -> Res<()> {
        self.conn.execute("DELETE FROM outbox WHERE id = ?1", params![id]).map_err(sql)?;
        Ok(())
    }

    /// Au démarrage : les messages restés « en cours » quand Librix Mail
    /// s'est arrêté pendant leur envoi attendent un nouvel essai (lot BE2),
    /// tout de suite, avec la raison `error`. Partis ou non, on ne le sait
    /// pas : la boîte d'envoi les cherche par leur `Message-ID` avant de les
    /// renvoyer.
    pub fn outbox_recover(&mut self, error: &str) -> Res<()> {
        self.conn.execute("UPDATE outbox SET state = 'retry', last_error = ?1 WHERE state = 'sending'", params![error]).map_err(sql)?;
        Ok(())
    }

    /// Enregistre (ou remplace) la copie de secours d'un brouillon (lot G4).
    pub fn backup_put(&mut self, key: &str, data: &str) -> Res<()> {
        self.conn.execute("INSERT OR REPLACE INTO draft_backups (key, data) VALUES (?1, ?2)", params![key, data]).map_err(sql)?;
        Ok(())
    }

    /// Réglages enregistrés parmi `keys` (audit S8).
    pub fn prefs(&self, keys: &[&str]) -> Res<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare_cached("SELECT value FROM prefs WHERE key = ?1").map_err(sql)?;
        let mut out = Vec::new();
        for key in keys {
            if let Some(value) = stmt.query_row(params![key], |r| r.get::<_, String>(0)).optional().map_err(sql)? {
                out.push(((*key).to_string(), value));
            }
        }
        Ok(out)
    }

    /// Enregistre un réglage, ou le retire (`None`).
    pub fn pref_set(&mut self, key: &str, value: Option<&str>) -> Res<()> {
        match value {
            Some(v) => self.conn.execute("INSERT OR REPLACE INTO prefs (key, value) VALUES (?1, ?2)", params![key, v]),
            None => self.conn.execute("DELETE FROM prefs WHERE key = ?1", params![key]),
        }
        .map_err(sql)?;
        Ok(())
    }

    /// Retire une copie de secours ; `true` si elle existait.
    pub fn backup_remove(&mut self, key: &str) -> Res<bool> {
        Ok(self.conn.execute("DELETE FROM draft_backups WHERE key = ?1", params![key]).map_err(sql)? > 0)
    }

    /// Garde la réponse donnée à une invitation (lot H1).
    pub fn answer_put(&mut self, account: &str, uid: &str, recurrence: &str, answer: &str, sequence: i64) -> Res<()> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO invitation_answers (account, uid, recurrence, answer, sequence) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![account, uid, recurrence, answer, sequence],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Réponse donnée à cette version de l'invitation ou à une plus récente ;
    /// `None` si l'organisateur l'a modifiée depuis (nouvelle réponse attendue).
    pub fn answer_for(&self, account: &str, uid: &str, recurrence: &str, sequence: i64) -> Res<Option<String>> {
        self.conn
            .query_row(
                "SELECT answer FROM invitation_answers WHERE account = ?1 AND uid = ?2 AND recurrence = ?3 AND sequence >= ?4",
                params![account, uid, recurrence, sequence],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)
    }

    /// Note le dossier d'origine de messages envoyés dans « Éléments supprimés »
    /// (par leur `Message-ID`), et oublie les notes de plus de
    /// [`TRASH_ORIGIN_DAYS`] jours.
    pub fn trash_origins_put(&mut self, account: &str, mailbox: &str, message_ids: &[String], now: i64) -> Res<()> {
        let tx = self.conn.savepoint().map_err(sql)?;
        for message_id in message_ids {
            tx.execute(
                "INSERT OR REPLACE INTO trash_origins (account, message_id, mailbox, deleted_at) VALUES (?1, ?2, ?3, ?4)",
                params![account, message_id, mailbox, now],
            )
            .map_err(sql)?;
        }
        let oldest = now.saturating_sub(TRASH_ORIGIN_DAYS.saturating_mul(86_400));
        tx.execute("DELETE FROM trash_origins WHERE deleted_at < ?1", params![oldest]).map_err(sql)?;
        tx.commit().map_err(sql)
    }

    /// Dossiers d'origine notés pour ce `Message-ID`, du plus récent au plus ancien.
    pub fn trash_origins(&self, account: &str, message_id: &str) -> Res<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT mailbox FROM trash_origins WHERE account = ?1 AND message_id = ?2 ORDER BY deleted_at DESC, mailbox")
            .map_err(sql)?;
        let rows = stmt.query_map(params![account, message_id], |r| r.get(0)).map_err(sql)?;
        rows.collect::<Result<Vec<String>, _>>().map_err(sql)
    }

    /// Oublie le dossier d'origine de messages restaurés : (`Message-ID`, dossier).
    pub fn trash_origins_forget(&mut self, account: &str, restored: &[(String, String)]) -> Res<()> {
        let tx = self.conn.savepoint().map_err(sql)?;
        for (message_id, mailbox) in restored {
            tx.execute(
                "DELETE FROM trash_origins WHERE account = ?1 AND message_id = ?2 AND mailbox = ?3",
                params![account, message_id, mailbox],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)
    }

    /// Note l'accusé de lecture du message `message_id` comme envoyé ou refusé
    /// (audit S10) ; les notes de plus de deux ans sont oubliées.
    pub fn receipt_done_put(&mut self, account: &str, message_id: &str, now: i64) -> Res<()> {
        let tx = self.conn.savepoint().map_err(sql)?;
        tx.execute("INSERT OR REPLACE INTO receipts_done (account, message_id, at) VALUES (?1, ?2, ?3)", params![account, message_id, now])
            .map_err(sql)?;
        tx.execute("DELETE FROM receipts_done WHERE at < ?1", params![now.saturating_sub(2 * 365 * 86_400)]).map_err(sql)?;
        tx.commit().map_err(sql)
    }

    /// L'accusé de ce message est-il déjà envoyé ou refusé ?
    pub fn receipt_done(&self, account: &str, message_id: &str) -> Res<bool> {
        self.conn
            .query_row("SELECT 1 FROM receipts_done WHERE account = ?1 AND message_id = ?2", params![account, message_id], |_| Ok(()))
            .optional()
            .map(|found| found.is_some())
            .map_err(sql)
    }

    // ------------------------------------------------------------ relances (lot RL)

    /// Suit un message envoyé ; remplace le suivi du même message.
    pub fn follow_up_put(&mut self, row: &FollowUpRow) -> Res<()> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO follow_ups (account, message_id, due, sent_at, subject, recipients)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![row.account, row.message_id, row.due, row.sent_at, row.subject, row.recipients.join("\n")],
            )
            .map(|_| ())
            .map_err(sql)
    }

    /// Réglages de l'absence répondue par Librix Mail pour `account` (lot AC), en JSON.
    pub fn app_absence(&self, account: &str) -> Res<Option<String>> {
        self.conn
            .prepare_cached("SELECT data FROM app_absences WHERE account = ?1")
            .map_err(sql)?
            .query_row(params![account], |r| r.get(0))
            .optional()
            .map_err(sql)
    }

    /// Comptes qui ont une absence répondue par Librix Mail (lot AC).
    pub fn app_absence_accounts(&self) -> Res<Vec<String>> {
        let mut stmt = self.conn.prepare_cached("SELECT account FROM app_absences ORDER BY account").map_err(sql)?;
        let rows = stmt.query_map(params![], |r| r.get(0)).map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Enregistre (`Some`) ou retire (`None`) l'absence de `account` (lot AC) ;
    /// `fresh` : nouvelle absence, la liste des expéditeurs répondus repart de zéro.
    pub fn set_app_absence(&mut self, account: &str, data: Option<&str>, fresh: bool) -> Res<()> {
        self.atomically(|c| {
            let written = match data {
                Some(d) => c.conn.execute("INSERT OR REPLACE INTO app_absences (account, data) VALUES (?1, ?2)", params![account, d]),
                None => c.conn.execute("DELETE FROM app_absences WHERE account = ?1", params![account]),
            };
            written.map_err(sql)?;
            if fresh {
                c.conn.execute("DELETE FROM absence_replies WHERE account = ?1", params![account]).map_err(sql)?;
            }
            Ok(())
        })
    }

    /// Réserve la réponse d'absence à `email` (lot AC) : `false` si cet
    /// expéditeur a déjà eu la sienne pendant cette absence.
    pub fn claim_absence_reply(&mut self, account: &str, email: &str, name: &str, at: i64) -> Res<bool> {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO absence_replies (account, key, email, name, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![account, email.trim().to_lowercase(), email.trim(), name, at],
            )
            .map(|n| n > 0)
            .map_err(sql)
    }

    /// Libère une réponse réservée qui n'a pas pu partir (lot AC).
    pub fn release_absence_reply(&mut self, account: &str, email: &str) -> Res<()> {
        self.conn
            .execute("DELETE FROM absence_replies WHERE account = ?1 AND key = ?2", params![account, email.trim().to_lowercase()])
            .map(|_| ())
            .map_err(sql)
    }

    /// Réponses d'absence parties pour `account` (lot AC) : (adresse, nom,
    /// heure), de la plus récente à la plus ancienne.
    pub fn absence_replies(&self, account: &str) -> Res<Vec<(String, String, i64)>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT email, name, at FROM absence_replies WHERE account = ?1 ORDER BY at DESC, key")
            .map_err(sql)?;
        let rows = stmt.query_map(params![account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Ne suit plus ce message ; `false` s'il n'était pas suivi.
    pub fn follow_up_remove(&mut self, account: &str, message_id: &str) -> Res<bool> {
        self.conn
            .execute("DELETE FROM follow_ups WHERE account = ?1 AND message_id = ?2", params![account, message_id])
            .map(|n| n > 0)
            .map_err(sql)
    }

    /// Relances en cours, de la plus proche à la plus lointaine.
    pub fn follow_ups(&self) -> Res<Vec<FollowUpRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT account, message_id, due, sent_at, subject, recipients FROM follow_ups ORDER BY due, account, message_id")
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![], |r| {
                Ok(FollowUpRow {
                    account: r.get(0)?,
                    message_id: r.get(1)?,
                    due: r.get(2)?,
                    sent_at: r.get(3)?,
                    subject: r.get(4)?,
                    recipients: r.get::<_, String>(5)?.split('\n').filter(|s| !s.is_empty()).map(str::to_owned).collect(),
                })
            })
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Une réponse au message `message_id` est-elle en cache dans ce compte ?
    /// Reconnue à `In-Reply-To` ou `References` (colonne `parents`, lot U1),
    /// messages envoyés compris : une relance envoyée compte aussi.
    pub fn has_reply(&self, account: &str, message_id: &str) -> Res<bool> {
        if message_id.is_empty() {
            return Ok(false);
        }
        self.conn
            .prepare_cached(
                "SELECT 1 FROM messages WHERE account = ?1 AND parents IS NOT NULL
                 AND instr(' ' || parents || ' ', ' ' || ?2 || ' ') > 0 LIMIT 1",
            )
            .map_err(sql)?
            .query_row(params![account, message_id], |_| Ok(()))
            .optional()
            .map(|found| found.is_some())
            .map_err(sql)
    }

    /// Copie en cache d'un message de ce compte, la plus récente (en principe
    /// celle d'« Éléments envoyés »).
    pub fn copy_of(&self, account: &str, message_id: &str) -> Res<Option<ImapRef>> {
        self.conn
            .query_row(
                "SELECT path, uid FROM messages WHERE account = ?1 AND message_id = ?2 ORDER BY date DESC LIMIT 1",
                params![account, message_id],
                |r| Ok(ImapRef { account: account.to_owned(), mailbox: r.get(0)?, uid: r.get(1)? }),
            )
            .optional()
            .map_err(sql)
    }

    /// `Message-ID`, objet, destinataires et date d'un message en cache.
    pub fn sent_info(&self, r: &ImapRef) -> Res<Option<SentInfo>> {
        self.conn
            .query_row(
                "SELECT COALESCE(message_id, ''), subject, COALESCE(recipients, ''), date
                 FROM messages WHERE account = ?1 AND path = ?2 AND uid = ?3",
                params![r.account, r.mailbox, r.uid],
                |row| {
                    Ok(SentInfo {
                        message_id: row.get(0)?,
                        subject: row.get(1)?,
                        recipients: row.get::<_, String>(2)?.split_whitespace().map(str::to_owned).collect(),
                        date: row.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(sql)
    }

    /// Copies de secours restantes : (clé, copie). Sans celles des messages qui
    /// attendent dans la boîte d'envoi ou sont en train de partir (lot BE1) :
    /// les reproposer ferait envoyer le message deux fois.
    pub fn backups(&self) -> Res<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT key, data FROM draft_backups
                 WHERE key NOT IN (SELECT origin FROM outbox WHERE state IN ('held', 'sending', 'retry', 'failed')) ORDER BY key",
            )
            .map_err(sql)?;
        let rows = stmt.query_map(params![], |r| Ok((r.get(0)?, r.get(1)?))).map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Nombre de messages concernés par des actions en attente.
    pub fn pending_count(&self) -> Res<u32> {
        // Compté par SQLite (UID séparés par des virgules), sans relire ni
        // découper chaque action (audit P7).
        let total: i64 = self
            .conn
            .prepare_cached(
                "SELECT (SELECT COALESCE(SUM(CASE WHEN uids = '' THEN 0
                                                  ELSE length(uids) - length(replace(uids, ',', '')) + 1 END), 0)
                         FROM pending_actions)
                      + (SELECT COUNT(*) FROM pending_sent)",
            )
            .map_err(sql)?
            .query_row(params![], |r| r.get(0))
            .map_err(sql)?;
        Ok(u32::try_from(total).unwrap_or(u32::MAX))
    }

    // ------------------------------------------------------------ contacts et agenda

    /// Remplace la liste des carnets / agendas d'un compte.
    pub fn pim_set_collections(&mut self, account: &str, kind: &str, list: &[PimCollection]) -> Res<()> {
        self.revisions.touch_pim();
        let tx = self.conn.savepoint().map_err(sql)?;
        tx.execute("DELETE FROM pim_collections WHERE account = ?1 AND kind = ?2", params![account, kind]).map_err(sql)?;
        for c in list {
            tx.execute(
                "INSERT OR REPLACE INTO pim_collections (account, url, kind, name, color, components) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![account, c.url, kind, c.name, c.color, c.components],
            )
            .map_err(sql)?;
        }
        // Contenu des collections disparues.
        tx.execute(
            "DELETE FROM pim_items WHERE account = ?1 AND kind = ?2
             AND collection NOT IN (SELECT url FROM pim_collections WHERE account = ?1 AND kind = ?2)",
            params![account, kind],
        )
        .map_err(sql)?;
        // Tâches (lot TA) : rangées dans les agendas, sous leur propre type.
        if kind == "calendar" {
            tx.execute(
                "DELETE FROM pim_items WHERE account = ?1 AND kind = 'tasks'
                 AND collection NOT IN (SELECT url FROM pim_collections WHERE account = ?1 AND kind = 'calendar')",
                params![account],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)
    }

    /// Version des carnets, agendas et de leur contenu : change à chaque
    /// écriture (`pim_*`), jamais deux fois la même, même après réouverture.
    #[must_use]
    pub fn pim_revision(&self) -> u64 {
        self.revisions.pim
    }

    /// Version des adresses collectées (lot J13) ; la suppression d'un compte
    /// la change aussi.
    pub fn addresses_revision(&self) -> u64 {
        self.revisions.addresses.max(self.revisions.all)
    }

    /// Adresses collectées pour la complétion (lot J13), tous comptes réunis :
    /// une adresse utilisée depuis deux comptes compte leurs deux envois.
    pub fn collected_addresses(&self) -> Res<Vec<CollectedAddress>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT MAX(email), MAX(name), SUM(sent), MAX(last) FROM collected_addresses GROUP BY key")
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![], |r| Ok(CollectedAddress { email: r.get(0)?, name: r.get(1)?, sent: r.get(2)?, last: r.get(3)? }))
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Note les destinataires d'un envoi de Librix Mail depuis `account` :
    /// (nom, adresse). Une adresse écartée à laquelle on écrit de nouveau revient.
    pub fn note_sent_to(&mut self, account: &str, recipients: &[(String, String)], when: i64) -> Res<()> {
        if recipients.is_empty() {
            return Ok(());
        }
        self.atomically(|c| collect_addresses(&c.conn, account, recipients, when, false))?;
        self.revisions.touch_addresses();
        Ok(())
    }

    /// Écarte une adresse de la complétion (elle reste dans les messages) ;
    /// ses prochains messages trouvés dans « Envoyés » ne la ramènent pas.
    pub fn forget_address(&mut self, email: &str) -> Res<()> {
        let key = email.trim().to_lowercase();
        self.atomically(|c| {
            c.conn.execute("INSERT OR IGNORE INTO forgotten_addresses (key) VALUES (?1)", params![key]).map_err(sql)?;
            c.conn.execute("DELETE FROM collected_addresses WHERE key = ?1", params![key]).map_err(sql)?;
            Ok(())
        })?;
        self.revisions.touch_addresses();
        Ok(())
    }

    pub fn pim_collections(&self) -> Res<Vec<PimCollection>> {
        let mut stmt = self
            .conn
            .prepare("SELECT account, url, kind, name, color, components FROM pim_collections ORDER BY account, name")
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![], |r| {
                Ok(PimCollection {
                    account: r.get(0)?,
                    url: r.get(1)?,
                    kind: r.get(2)?,
                    name: r.get(3)?,
                    color: r.get(4)?,
                    components: r.get(5)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Contenu d'une collection tel que relu sur le serveur (remplace l'ancien).
    pub fn pim_replace_items(&mut self, account: &str, kind: &str, collection: &str, items: &[PimItem]) -> Res<()> {
        self.revisions.touch_pim();
        let tx = self.conn.savepoint().map_err(sql)?;
        tx.execute("DELETE FROM pim_items WHERE account = ?1 AND kind = ?2 AND collection = ?3", params![account, kind, collection])
            .map_err(sql)?;
        for i in items {
            tx.execute(
                "INSERT OR REPLACE INTO pim_items (id, kind, account, collection, url, etag, raw, data)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![i.id, kind, account, collection, i.url, i.etag, i.raw, i.data],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)
    }

    /// Remplace tous les éléments d'un compte en une seule transaction : un
    /// import de sauvegarde interrompu ne vide pas « Sur cet ordinateur » (C2).
    ///
    /// # Errors
    ///
    /// Erreur de la base du cache (la transaction est alors annulée).
    pub fn pim_replace_account(&mut self, account: &str, items: &[(String, String, PimItem)]) -> Res<()> {
        self.revisions.touch_pim();
        let tx = self.conn.savepoint().map_err(sql)?;
        tx.execute("DELETE FROM pim_items WHERE account = ?1", params![account]).map_err(sql)?;
        for (kind, collection, i) in items {
            tx.execute(
                "INSERT OR REPLACE INTO pim_items (id, kind, account, collection, url, etag, raw, data)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![i.id, kind, account, collection, i.url, i.etag, i.raw, i.data],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)
    }

    pub fn pim_put(&mut self, kind: &str, account: &str, collection: &str, item: &PimItem) -> Res<()> {
        self.revisions.touch_pim();
        self.conn
            .execute(
                "INSERT OR REPLACE INTO pim_items (id, kind, account, collection, url, etag, raw, data)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![item.id, kind, account, collection, item.url, item.etag, item.raw, item.data],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Éléments d'un compte (sauvegarde de « Sur cet ordinateur ») : (genre, collection, élément).
    pub fn pim_items_of(&self, account: &str) -> Res<Vec<(String, String, PimItem)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT kind, collection, id, url, etag, raw, data FROM pim_items WHERE account = ?1 ORDER BY id")
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![account], |r| {
                Ok((r.get(0)?, r.get(1)?, PimItem { id: r.get(2)?, url: r.get(3)?, etag: r.get(4)?, raw: r.get(5)?, data: r.get(6)? }))
            })
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    pub fn pim_delete(&mut self, id: &str) -> Res<()> {
        self.revisions.touch_pim();
        self.conn.execute("DELETE FROM pim_items WHERE id = ?1", params![id]).map_err(sql)?;
        Ok(())
    }

    /// Un élément : (compte, collection, contenu).
    pub fn pim_get(&self, id: &str) -> Res<Option<(String, String, PimItem)>> {
        self.conn
            .query_row("SELECT account, collection, id, url, etag, raw, data FROM pim_items WHERE id = ?1", params![id], |r| {
                Ok((r.get(0)?, r.get(1)?, PimItem { id: r.get(2)?, url: r.get(3)?, etag: r.get(4)?, raw: r.get(5)?, data: r.get(6)? }))
            })
            .optional()
            .map_err(sql)
    }

    /// Contenus JSON d'un type (`contacts` ou `calendar`).
    pub fn pim_data(&self, kind: &str) -> Res<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT data FROM pim_items WHERE kind = ?1").map_err(sql)?;
        let rows = stmt.query_map(params![kind], |r| r.get::<_, String>(0)).map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// Images distantes autorisées : corps réécrit (images intégrées) et marqué.
    pub fn allow_images(&mut self, id: MessageId, html: &str) -> Res<()> {
        let r = self.imap_ref(id).ok_or_else(|| tr!("message #{id} inconnu", id = id))?;
        self.conn
            .execute(
                "UPDATE bodies SET html = ?4, images = 1 WHERE account = ?1 AND path = ?2 AND uid = ?3",
                params![r.account, r.mailbox, r.uid, html],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Message chiffré tel que reçu (lot D3a), s'il est gardé.
    pub fn ciphertext(&self, id: MessageId) -> Res<Option<Vec<u8>>> {
        let Some(r) = self.imap_ref(id) else { return Ok(None) };
        self.conn
            .query_row(
                "SELECT ciphertext FROM bodies WHERE account = ?1 AND path = ?2 AND uid = ?3",
                params![r.account, r.mailbox, r.uid],
                |row| row.get::<_, Option<Vec<u8>>>(0),
            )
            .optional()
            .map(Option::flatten)
            .map_err(sql)
    }

    /// Signature S/MIME examinée de nouveau (JSON, ou [`UNSIGNED`]), pour un
    /// corps gardé avant le lot D1 dont le message n'est pas signé.
    pub fn set_signature(&mut self, id: MessageId, signature: &str) -> Res<()> {
        let r = self.imap_ref(id).ok_or_else(|| tr!("message #{id} inconnu", id = id))?;
        self.conn
            .execute(
                "UPDATE bodies SET signature = ?4 WHERE account = ?1 AND path = ?2 AND uid = ?3",
                params![r.account, r.mailbox, r.uid, signature],
            )
            .map_err(sql)?;
        Ok(())
    }

    // ------------------------------------------------------------ hors connexion

    /// Messages en cache dont le corps n'est pas encore téléchargé (plus récents d'abord).
    pub fn uids_without_body(&self, account: &str, path: &str, limit: usize) -> Res<Vec<u32>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT m.uid FROM messages m WHERE m.account = ?1 AND m.path = ?2
                 AND NOT EXISTS (SELECT 1 FROM bodies b
                                 WHERE b.account = m.account AND b.path = m.path AND b.uid = m.uid)
                 ORDER BY m.uid DESC LIMIT ?3",
            )
            .map_err(sql)?;
        let rows = stmt.query_map(params![account, path, i64::try_from(limit).unwrap_or(i64::MAX)], |r| r.get::<_, u32>(0)).map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    pub fn count_without_body(&self, account: &str, path: &str) -> Res<u32> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM messages m WHERE m.account = ?1 AND m.path = ?2
                 AND NOT EXISTS (SELECT 1 FROM bodies b
                                 WHERE b.account = m.account AND b.path = m.path AND b.uid = m.uid)",
                params![account, path],
                |r| r.get(0),
            )
            .map_err(sql)
    }

    fn body_extra(&self, account: &str, path: &str, uid: u32) -> Res<BodyExtra> {
        self.conn
            .query_row(
                "SELECT to_list, cc_list, reply_to, message_id, refs, files, images, signature, sender_check, receipt_to, receipt_check,
                        unsubscribe, unsubscribe_to, to_names, cc_names, sender_auth
                 FROM bodies
                 WHERE account = ?1 AND path = ?2 AND uid = ?3",
                params![account, path, uid],
                |r| {
                    let (to, cc, reply): (String, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
                    let files: String = r.get(5)?;
                    let attachments = serde_json::from_str::<Vec<AttachmentInfo>>(&files).ok();
                    Ok(BodyExtra {
                        to_list: split(&to),
                        cc_list: split(&cc),
                        to_names: split_lines(&r.get::<_, String>(13)?),
                        cc_names: split_lines(&r.get::<_, String>(14)?),
                        reply_to: split(&reply),
                        // Liste des pièces jointes absente (ancienne version) : à relire.
                        message_id: if attachments.is_some() { r.get(3)? } else { String::new() },
                        references: r.get(4)?,
                        attachments: attachments.unwrap_or_default(),
                        images_allowed: r.get(6)?,
                        signature: r.get(7)?,
                        ciphertext: Vec::new(),
                        sender_check: r.get(8)?,
                        sender_verified: r.get::<_, String>(15)? == "1",
                        receipt_to: r.get(9)?,
                        receipt_check: r.get(10)?,
                        unsubscribe: r.get(11)?,
                        unsubscribe_to: r.get(12)?,
                    })
                },
            )
            .optional()
            .map(Option::unwrap_or_default)
            .map_err(sql)
    }

    // ------------------------------------------------------------ corps

    /// Corps déjà téléchargé : (destinataires, HTML affichable).
    pub fn body(&self, account: &str, path: &str, uid: u32) -> Res<Option<(String, String)>> {
        self.conn
            .query_row("SELECT to_addr, html FROM bodies WHERE account = ?1 AND path = ?2 AND uid = ?3", params![account, path, uid], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(sql)
    }

    pub fn save_body(&mut self, account: &str, path: &str, uid: u32, to: &str, html: &str, extra: &BodyExtra) -> Res<()> {
        let known = self
            .conn
            .prepare_cached("SELECT 1 FROM bodies WHERE account = ?1 AND path = ?2 AND uid = ?3")
            .map_err(sql)?
            .exists(params![account, path, uid])
            .map_err(sql)?;
        // « - » : message sans Message-ID (distinct d'une ligne d'avant la migration).
        let message_id = if extra.message_id.is_empty() { "-" } else { extra.message_id.as_str() };
        self.conn
            .execute(
                "INSERT OR REPLACE INTO bodies
                   (account, path, uid, to_addr, html, to_list, cc_list, reply_to, message_id, refs, files, signature, ciphertext, sender_check,
                    receipt_to, receipt_check, unsubscribe, unsubscribe_to, to_names, cc_names, sender_auth)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
                params![
                    account,
                    path,
                    uid,
                    to,
                    html,
                    join(&extra.to_list),
                    join(&extra.cc_list),
                    join(&extra.reply_to),
                    message_id,
                    extra.references,
                    serde_json::to_string(&extra.attachments).unwrap_or_else(|_| "[]".into()),
                    extra.signature,
                    (!extra.ciphertext.is_empty()).then_some(&extra.ciphertext),
                    extra.sender_check,
                    extra.receipt_to,
                    extra.receipt_check,
                    extra.unsubscribe,
                    extra.unsubscribe_to,
                    join_lines(&extra.to_names),
                    join_lines(&extra.cc_names),
                    if extra.sender_verified { "1" } else { "" }
                ],
            )
            .map_err(sql)?;
        // Message envoyé gardé pour la première fois : ses destinataires
        // entrent dans la complétion, comptés une fois (lot J13).
        if !known {
            let sent: Option<i64> = self
                .conn
                .prepare_cached(
                    "SELECT m.date FROM folders f JOIN messages m ON m.account = f.account AND m.path = f.path
                     WHERE f.account = ?1 AND f.path = ?2 AND f.role = 'sent' AND m.uid = ?3",
                )
                .map_err(sql)?
                .query_row(params![account, path, uid], |r| r.get(0))
                .optional()
                .map_err(sql)?;
            if let Some(date) = sent {
                let recipients = recipients_of(to, &join(&extra.to_list), &join(&extra.cc_list));
                collect_addresses(&self.conn, account, &recipients, date, true)?;
                self.revisions.touch_addresses();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(uid: u32, date: i64, seen: bool) -> Header {
        Header {
            uid,
            from_name: "Marie".into(),
            from_email: "marie@example.com".into(),
            subject: format!("Sujet {uid}"),
            preview: "Bonjour".into(),
            date,
            flags: Flags { seen, ..Flags::default() },
            has_attachments: uid == 2,
            thread: None,
        }
    }

    #[test]
    fn mcp1_lecture_seule_et_comptes_ouverts() {
        let dir = std::env::temp_dir().join(format!("librix-mcp1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("cache.sqlite");
        assert!(open_profile_read_only(&path).is_err(), "cache absent : erreur, rien de créé");
        assert!(!path.exists());
        {
            // Cache en clair (trousseau indisponible) : lu sans clé.
            let mut c = Cache::open(&path).unwrap();
            c.upsert_headers("a1", "INBOX", &[header(1, 100, false), header(2, 200, true)]).unwrap();
            c.upsert_headers("a1", "Archives", &[header(3, 300, true)]).unwrap();
            c.upsert_headers("a2", "INBOX", &[header(4, 400, false)]).unwrap();
        }
        let mut ro = open_profile_read_only(&path).unwrap();
        let all = SearchQuery::default();
        let (found, more) = ro.search_scoped(&all, &["a1".into()], None, 10).unwrap();
        assert_eq!(found.iter().map(|m| m.uid).collect::<Vec<_>>(), vec![3, 2, 1], "compte a2 jamais rendu");
        assert!(!more);
        let (found, more) = ro.search_scoped(&all, &["a1".into(), "a2".into()], Some("INBOX"), 1).unwrap();
        assert_eq!((found.iter().map(|m| m.uid).collect::<Vec<_>>(), more), (vec![4], true), "dossier, limite et suite");
        let unread = SearchQuery::parse("est:nonlu").unwrap();
        let (found, _) = ro.search_scoped(&unread, &["a1".into()], None, 10).unwrap();
        assert_eq!(found.iter().map(|m| m.uid).collect::<Vec<_>>(), vec![1]);
        assert!(ro.search_scoped(&all, &[], None, 10).unwrap().0.is_empty(), "aucun compte ouvert : rien");
        assert!(ro.pref_set("librix.mcp", Some("{}")).is_err(), "aucune écriture possible");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reglages_des_versions_precedentes_repris() {
        let c = Cache::in_memory().unwrap();
        let old = |name: &str| format!("{OLD_PREF_PREFIX}{name}");
        c.conn.execute("INSERT INTO prefs (key, value) VALUES (?1, 'ancien')", params![old("rules")]).unwrap();
        c.conn.execute("INSERT INTO prefs (key, value) VALUES (?1, 'ancien')", params![old("mail")]).unwrap();
        c.conn.execute("INSERT INTO prefs (key, value) VALUES ('librix.mail', 'nouveau')", params![]).unwrap();
        take_over_old_prefs(&c.conn).unwrap();
        let got = c.prefs(&["librix.mail", "librix.rules"]).unwrap();
        assert_eq!(
            got,
            vec![("librix.mail".to_string(), "nouveau".to_string()), ("librix.rules".into(), "ancien".into())],
            "ancien réglage repris, sauf s'il existe déjà sous le nouveau nom"
        );
        let left: i64 = c
            .conn
            .query_row("SELECT count(*) FROM prefs WHERE substr(key, 1, length(?1)) = ?1", params![OLD_PREF_PREFIX], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0, "plus aucun ancien réglage");
    }

    #[test]
    fn s8_regles_et_signatures_dans_le_cache() {
        let mut c = Cache::in_memory().unwrap();
        assert_eq!(c.prefs(&["librix.rules"]).unwrap(), Vec::<(String, String)>::new());
        c.pref_set("librix.rules", Some("[{\"name\":\"Factures\"}]")).unwrap();
        c.pref_set("librix.mail", Some("{}")).unwrap();
        c.pref_set("librix.mail", Some("{\"signatures\":{}}")).unwrap();
        let got = c.prefs(&["librix.mail", "librix.rules", "librix.rules.moved"]).unwrap();
        assert_eq!(
            got,
            vec![
                ("librix.mail".to_string(), "{\"signatures\":{}}".to_string()),
                ("librix.rules".into(), "[{\"name\":\"Factures\"}]".into())
            ],
            "la dernière valeur, et seulement les clés présentes"
        );
        c.pref_set("librix.rules", None).unwrap();
        assert_eq!(c.prefs(&["librix.rules"]).unwrap().len(), 0, "retirée");
    }

    #[test]
    fn p7_une_transaction_pour_la_synchronisation() {
        let mut c = Cache::in_memory().unwrap();
        c.upsert_headers("a", "INBOX", &[header(1, 10, false), header(2, 20, false)]).unwrap();
        // Échec en cours de route : rien de ce qui précède n'est gardé.
        let failed: Res<()> = c.atomically(|c| {
            c.upsert_headers("a", "INBOX", &[header(3, 30, false)])?;
            c.delete_messages("a", "INBOX", &[1])?;
            Err("coupure".into())
        });
        assert!(failed.is_err());
        assert_eq!(c.cached_uids("a", "INBOX").unwrap(), vec![1, 2], "rien d'écrit");
        // Réussite : tout est gardé, et une transaction suivante reste possible.
        c.atomically(|c| {
            c.upsert_headers("a", "INBOX", &[header(3, 30, false)])?;
            c.update_flags("a", "INBOX", &[(2, Flags { seen: true, ..Flags::default() })])
        })
        .unwrap();
        assert_eq!(c.cached_uids("a", "INBOX").unwrap(), vec![1, 2, 3]);
        assert!(c.header("a", "INBOX", 2).unwrap().unwrap().flags.seen);
        // Transaction laissée ouverte (panique pendant l'écriture) : annulée au passage suivant.
        c.conn.execute_batch("BEGIN").unwrap();
        c.atomically(|c| c.delete_messages("a", "INBOX", &[3])).unwrap();
        assert_eq!(c.cached_uids("a", "INBOX").unwrap(), vec![1, 2]);
    }

    #[test]
    fn rc2_actions_en_attente_gardees_a_la_synchronisation() {
        // Hors ligne : le message 2 a été déplacé, le message 1 lu. La
        // synchronisation relit le serveur, qui n'a encore rien reçu : le
        // message 2 ne revient pas, le message 1 reste lu (lot RC2).
        let mut c = Cache::in_memory().unwrap();
        let action = |kind: &str, uid: u32, arg: &str| PendingAction {
            id: 0,
            kind: kind.into(),
            account: "a".into(),
            mailbox: "INBOX".into(),
            uids: vec![uid],
            arg: arg.into(),
            value: true,
        };
        c.pending_push(&action("move", 2, "a:Archive")).unwrap();
        c.pending_push(&action("flag", 1, "\\Seen")).unwrap();
        c.upsert_headers("a", "INBOX", &[header(1, 10, false), header(2, 20, false), header(3, 30, false)]).unwrap();
        assert_eq!(c.cached_uids("a", "INBOX").unwrap(), vec![1, 3], "message déplacé gardé hors du dossier");
        assert!(c.header("a", "INBOX", 1).unwrap().unwrap().flags.seen, "marque « lu » en attente gardée");
        c.update_flags("a", "INBOX", &[(1, Flags::default())]).unwrap();
        assert!(c.header("a", "INBOX", 1).unwrap().unwrap().flags.seen, "toujours lu après la relecture des états");
        // Autre dossier : rien n'est écarté.
        c.upsert_headers("a", "Archive", &[header(2, 20, false)]).unwrap();
        assert_eq!(c.cached_uids("a", "Archive").unwrap(), vec![2]);
        // Actions envoyées : l'état du serveur reprend la main.
        for pending in c.pending_actions().unwrap() {
            c.pending_remove(pending.id).unwrap();
        }
        c.update_flags("a", "INBOX", &[(1, Flags::default())]).unwrap();
        assert!(!c.header("a", "INBOX", 1).unwrap().unwrap().flags.seen);
        c.upsert_headers("a", "INBOX", &[header(2, 20, false)]).unwrap();
        assert_eq!(c.cached_uids("a", "INBOX").unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn p7_drapeaux_reecrits_seulement_s_ils_changent() {
        let mut c = Cache::in_memory().unwrap();
        c.upsert_headers("a", "INBOX", &[header(1, 10, false), header(2, 20, true)]).unwrap();
        let before = c.revision("a", "INBOX");
        let same = [(1, Flags::default()), (2, Flags { seen: true, ..Flags::default() }), (9, Flags::default())];
        c.update_flags("a", "INBOX", &same).unwrap();
        assert_eq!(c.revision("a", "INBOX"), before, "rien de changé : même version de la liste");
        c.update_flags("a", "INBOX", &[(1, Flags { flagged: true, ..Flags::default() })]).unwrap();
        assert!(c.revision("a", "INBOX") > before);
        assert!(c.header("a", "INBOX", 1).unwrap().unwrap().flags.flagged);
    }

    #[test]
    fn p7_actions_en_attente_comptees_par_sqlite() {
        let c = Cache::in_memory().unwrap();
        c.conn
            .execute_batch(
                "INSERT INTO pending_actions (kind, account, mailbox, uids, arg, value) VALUES
                   ('flag', 'a', 'INBOX', '1,2,3', '\\Seen', 1), ('move', 'a', 'INBOX', '7', 'Archive', 0),
                   ('flag', 'a', 'INBOX', '', '\\Seen', 1);",
            )
            .unwrap();
        assert_eq!(c.pending_count().unwrap(), 4);
    }

    #[test]
    fn p1_version_de_la_liste() {
        let mut c = Cache::in_memory().unwrap();
        let start = c.revision("a", "INBOX");
        c.upsert_headers("a", "INBOX", &[header(1, 10, false)]).unwrap();
        let after_new = c.revision("a", "INBOX");
        assert!(after_new > start, "nouveau message : liste changée");
        assert_eq!(c.revision("a", "Archive"), start, "autre dossier inchangé");

        // Rien de neuf : la version ne bouge pas (synchronisation sans nouvelles).
        c.upsert_headers("a", "INBOX", &[]).unwrap();
        c.update_flags("a", "INBOX", &[(1, Flags { seen: false, flagged: false, answered: false, keywords: Vec::new() })]).unwrap();
        c.delete_messages("a", "INBOX", &[]).unwrap();
        c.set_flag("a", "INBOX", 1, "\\Seen", false).unwrap();
        assert_eq!(c.revision("a", "INBOX"), after_new, "aucune écriture réelle");

        c.set_flag("a", "INBOX", 1, "\\Seen", true).unwrap();
        let after_seen = c.revision("a", "INBOX");
        assert!(after_seen > after_new, "lu : liste changée");
        c.delete_messages("a", "INBOX", &[1]).unwrap();
        assert!(c.revision("a", "INBOX") > after_seen, "supprimé : liste changée");
        c.delete_account("b").unwrap();
        assert!(c.revision("a", "Archive") > start, "compte supprimé : toutes les listes à relire");
    }

    #[test]
    #[ignore = "mesure à la main : cargo test -p librixmail j6_mesure -- --ignored --nocapture"]
    fn j6_mesure_grande_boite() {
        // Boîte synthétique de 30 000 messages : ce que coûtait chaque cycle
        // avant le lot J6 (lecture et JSON de toute la liste, deux fois),
        // et ce qu'il coûte quand elle n'a pas changé (une version comparée).
        let mut c = Cache::in_memory().unwrap();
        let headers: Vec<Header> = (1..=30_000).map(|uid| header(uid, i64::from(uid), uid % 3 == 0)).collect();
        c.upsert_headers("a", "INBOX", &headers).unwrap();
        let started = std::time::Instant::now();
        let list = c.list("a", "INBOX").unwrap();
        let read = started.elapsed();
        let started = std::time::Instant::now();
        let json = serde_json::to_vec(&list).unwrap();
        let serialized = started.elapsed();
        let started = std::time::Instant::now();
        let revision = c.revision("a", "INBOX");
        let compared = started.elapsed();
        println!(
            "30 000 messages : lecture {read:?}, JSON {serialized:?} ({} Ko) ; liste inchangée : version {revision} lue en {compared:?}",
            json.len() / 1024
        );
        assert_eq!(list.len(), 30_000);
    }

    #[test]
    fn dossier_d_origine_des_messages_supprimes() {
        let mut c = Cache::in_memory().unwrap();
        let ids = vec!["<a@x>".to_string(), "<b@x>".to_string()];
        c.trash_origins_put("a", "Clients", &ids, 1_000_000_000).unwrap();
        assert_eq!(c.trash_origins("a", "<a@x>").unwrap(), ["Clients"]);
        assert_eq!(c.trash_origins("b", "<a@x>").unwrap(), Vec::<String>::new(), "autre compte");
        // Même Message-ID supprimé d'un second dossier : les deux restent notés, le plus récent d'abord.
        c.trash_origins_put("a", "Sent", &ids[..1], 1_000_000_100).unwrap();
        assert_eq!(c.trash_origins("a", "<a@x>").unwrap(), ["Sent", "Clients"]);
        c.trash_origins_forget("a", &[("<a@x>".to_string(), "Sent".to_string())]).unwrap();
        assert_eq!(c.trash_origins("a", "<a@x>").unwrap(), ["Clients"]);
        // Les notes trop anciennes sont oubliées.
        let later = 1_000_000_000 + (TRASH_ORIGIN_DAYS + 1) * 86_400;
        c.trash_origins_put("a", "INBOX", &["<c@x>".to_string()], later).unwrap();
        assert_eq!(c.trash_origins("a", "<b@x>").unwrap(), Vec::<String>::new());
        assert_eq!(c.trash_origins("a", "<c@x>").unwrap(), ["INBOX"]);
        c.delete_account("a").unwrap();
        assert_eq!(c.trash_origins("a", "<c@x>").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn apercus_restes_en_base64_decodes() {
        let mut c = Cache::in_memory().unwrap();
        let mut broken = header(1, 10, false);
        broken.preview = "Qm9uam91ciwgdm9pY2kgbGUgbWVzc2FnZSB0cmFuc2bDqXLDqS4N CkJvbmpvdXIsIHZvaWNpIGxl…".into();
        c.upsert_headers("a", "INBOX", &[broken, header(2, 20, false)]).unwrap();
        repair_base64_previews(&c.conn).unwrap();
        let fixed = c.header("a", "INBOX", 1).unwrap().unwrap();
        assert!(fixed.preview.starts_with("Bonjour, voici le message transf\u{e9}r\u{e9}."), "{}", fixed.preview);
        assert_eq!(c.header("a", "INBOX", 2).unwrap().unwrap().preview, "Bonjour");
    }

    #[test]
    fn o_apercus_gaches_repares() {
        assert_eq!(
            preview_without_mime_leak("test --=_librix_d570c5a9062169e6 Content-Type: text/html; charset=utf-8").as_deref(),
            Some("test")
        );
        assert_eq!(
            preview_without_mime_leak("test notification ------=_NextPart_001_6aff0513_2b87_77190def Content-Type: text/html").as_deref(),
            Some("test notification")
        );
        assert_eq!(preview_without_mime_leak("--=_librix_ab12cd34 Content-Transfer-Encoding: base64").as_deref(), Some(""));
        // Textes ordinaires : jamais touchés.
        for ok in ["Rendez-vous -- à confirmer", "voir --help Content-Type", "a--b Content-Type", "Bonjour"] {
            assert_eq!(preview_without_mime_leak(ok), None, "{ok}");
        }
        let mut c = Cache::in_memory().unwrap();
        let mut broken = header(1, 10, false);
        broken.preview = "test --=_librix_5e0972a3ed358652 Content-Type: text/html; charset=utf-8".into();
        c.upsert_headers("a", "INBOX", &[broken, header(2, 20, false)]).unwrap();
        repair_mime_previews(&c.conn).unwrap();
        assert_eq!(c.header("a", "INBOX", 1).unwrap().unwrap().preview, "test");
        assert_eq!(c.header("a", "INBOX", 2).unwrap().unwrap().preview, "Bonjour");
    }

    fn folder(account: &str, path: &str, role: FolderRole, parent: Option<&str>, depth: u32) -> Folder {
        Folder {
            id: format!("{account}:{path}"),
            account_id: account.into(),
            name: path.rsplit('/').next().unwrap().into(),
            path: path.into(),
            parent_id: parent.map(|p| format!("{account}:{p}")),
            depth,
            role,
            unread: 1,
            total: 3,
            subscribed: path != "Clients",
        }
    }

    #[test]
    fn folders_roundtrip_and_cleanup() {
        let mut c = Cache::in_memory().unwrap();
        c.set_accounts(&[Account { id: "a".into(), name: "A".into(), email: "a@x".into(), color: "#000".into() }]).unwrap();
        let mut tree = vec![
            folder("a", "INBOX", FolderRole::Inbox, None, 0),
            folder("a", "Clients", FolderRole::Custom, None, 0),
            folder("a", "Clients/Société", FolderRole::Custom, Some("Clients"), 1),
        ];
        tree[0].name = "Boîte de réception".into();
        c.save_folders("a", &tree).unwrap();
        assert_eq!(c.all_folders().unwrap(), tree);

        c.upsert_headers("a", "Clients/Société", &[header(1, 10, true)]).unwrap();
        // Le dossier disparaît du serveur : ses messages quittent le cache.
        c.save_folders("a", &tree[..2]).unwrap();
        assert_eq!(c.cached_uids("a", "Clients/Société").unwrap().len(), 0);
    }

    #[test]
    fn import_interrompu_garde_les_contacts_locaux() {
        // C2 : l'écriture des éléments « Sur cet ordinateur » échoue à mi-chemin.
        let mut c = Cache::in_memory().unwrap();
        let item = |id: &str| PimItem {
            id: id.into(),
            url: String::new(),
            etag: String::new(),
            raw: format!("BEGIN:VCARD {id}"),
            data: String::new(),
        };
        let before = vec![("contacts".to_string(), "local:contacts".to_string(), item("local|marie"))];
        c.pim_replace_account("local", &before).unwrap();
        c.conn
            .execute_batch(
                "CREATE TRIGGER panne BEFORE INSERT ON pim_items WHEN NEW.id = 'local|casse'
                 BEGIN SELECT RAISE(ABORT, 'disque plein'); END;",
            )
            .unwrap();
        let imported = vec![
            ("contacts".to_string(), "local:contacts".to_string(), item("local|sophie")),
            ("contacts".to_string(), "local:contacts".to_string(), item("local|casse")),
        ];
        assert!(c.pim_replace_account("local", &imported).is_err());
        let ids: Vec<String> = c.pim_items_of("local").unwrap().into_iter().map(|(_, _, i)| i.id).collect();
        assert_eq!(ids, ["local|marie"], "rien de l'import, rien de perdu");
    }

    #[test]
    fn noms_des_dossiers_speciaux_dans_la_langue_de_l_interface() {
        // Lot E3 : synchronisé en anglais, relu en français (langue des tests).
        let mut c = Cache::in_memory().unwrap();
        c.set_accounts(&[Account { id: "a".into(), name: "A".into(), email: "a@x".into(), color: "#000".into() }]).unwrap();
        let mut inbox = folder("a", "INBOX", FolderRole::Inbox, None, 0);
        inbox.name = "Inbox".into();
        let mut sent = folder("a", "Sent", FolderRole::Sent, None, 0);
        sent.name = "Sent Items".into();
        c.save_folders("a", &[inbox, sent, folder("a", "Clients", FolderRole::Custom, None, 0)]).unwrap();
        let names: Vec<String> = c.all_folders().unwrap().into_iter().map(|f| f.name).collect();
        assert_eq!(names, ["Boîte de réception", "Éléments envoyés", "Clients"], "dossier personnel : nom du serveur gardé");
    }

    #[test]
    fn messages_sync_cycle() {
        let mut c = Cache::in_memory().unwrap();
        c.upsert_headers("a", "INBOX", &[header(3, 30, false), header(1, 10, true), header(2, 20, true)]).unwrap();
        let list = c.list("a", "INBOX").unwrap();
        assert_eq!(list.iter().map(|m| m.subject.as_str()).collect::<Vec<_>>(), ["Sujet 3", "Sujet 2", "Sujet 1"]);
        let id3 = list[0].id;
        assert_eq!(c.list("a", "INBOX").unwrap()[0].id, id3, "identifiant stable");

        c.update_flags("a", "INBOX", &[(3, Flags { seen: true, flagged: true, answered: false, keywords: Vec::new() })]).unwrap();
        assert_eq!(c.is_seen("a", "INBOX", 3).unwrap(), Some(true));

        // UID 2 supprimé sur le serveur.
        c.delete_messages("a", "INBOX", &[2]).unwrap();
        assert_eq!(c.cached_uids("a", "INBOX").unwrap(), vec![1, 3]);

        let extra = BodyExtra {
            to_list: vec!["moi@x.fr".into(), "toi@y.fr".into()],
            cc_list: vec!["lui@z.fr".into()],
            to_names: vec!["Moi <moi@x.fr>".into(), "Dupont, Toi <toi@y.fr>".into()],
            cc_names: vec!["lui@z.fr".into()],
            reply_to: vec![],
            message_id: "<m3@x.fr>".into(),
            references: "<m1@x.fr> <m2@x.fr>".into(),
            images_allowed: false,
            attachments: vec![AttachmentInfo { index: 1, name: "devis.pdf".into(), content_type: "application/pdf".into(), size: 1234 }],
            signature: UNSIGNED.into(),
            ciphertext: Vec::new(),
            sender_check: "dmarc".into(),
            sender_verified: true,
            receipt_to: "marie@x.fr".into(),
            receipt_check: "return-path".into(),
            unsubscribe: "one-click".into(),
            unsubscribe_to: "https://liste.example/u/42".into(),
        };
        c.save_body("a", "INBOX", 3, "moi@x", "<p>corps</p>", &extra).unwrap();
        assert_eq!(c.message(id3).unwrap().unwrap().sender_check, "dmarc", "lot G1 : gardé avec le corps");
        assert!(c.message(id3).unwrap().unwrap().sender_verified, "lot IM : authentification gardée avec le corps");
        let kept = c.message(id3).unwrap().unwrap();
        assert_eq!(
            (kept.receipt_to.as_str(), kept.receipt_check.as_str()),
            ("marie@x.fr", "return-path"),
            "lot AR : demande d'accusé gardée"
        );
        assert_eq!(
            (kept.unsubscribe.as_str(), kept.unsubscribe_to.as_str()),
            ("one-click", "https://liste.example/u/42"),
            "lot DS : désabonnement gardé"
        );
        assert_eq!(c.body("a", "INBOX", 3).unwrap().unwrap().1, "<p>corps</p>");
        let m = c.message(id3).unwrap().expect("lisible hors ligne");
        assert_eq!((m.summary.subject.as_str(), m.to.as_str()), ("Sujet 3", "moi@x"));
        assert!(m.summary.flags.flagged);
        assert_eq!(m.to_list, extra.to_list);
        assert_eq!(m.cc_list, extra.cc_list);
        assert_eq!(m.to_names, extra.to_names, "lot DT : tous les destinataires, nom à virgule compris");
        assert_eq!(m.cc_names, extra.cc_names);
        assert_eq!(m.message_id, "<m3@x.fr>");
        assert_eq!(m.attachments, extra.attachments);
        assert!(!m.images_allowed);
        assert_eq!(m.signature, "", "examiné, non signé");
        c.set_signature(id3, "").unwrap();
        assert_eq!(c.message(id3).unwrap().unwrap().signature, NOT_EXAMINED, "corps d'avant le lot D1");
        c.set_signature(id3, r#"{"verdict":"verified"}"#).unwrap();
        assert_eq!(c.message(id3).unwrap().unwrap().signature, r#"{"verdict":"verified"}"#);
        assert_eq!(c.uids_without_body("a", "INBOX", 10).unwrap(), vec![1]);
        assert_eq!(c.count_without_body("a", "INBOX").unwrap(), 1);
        c.allow_images(id3, "<p>avec images</p>").unwrap();
        let m = c.message(id3).unwrap().unwrap();
        assert!(m.images_allowed);
        assert_eq!(m.body_html, "<p>avec images</p>");
        c.set_flag("a", "INBOX", 3, "\\Answered", true).unwrap();
        assert!(c.header("a", "INBOX", 3).unwrap().unwrap().flags.answered);
        // Message chiffré (lot D3a) : seul le chiffré est gardé, et relu à part.
        assert_eq!(c.ciphertext(id3).unwrap(), None);
        let encrypted = BodyExtra { signature: ENCRYPTED.into(), ciphertext: b"CMS".to_vec(), ..extra.clone() };
        c.save_body("a", "INBOX", 3, "moi@x", "", &encrypted).unwrap();
        assert_eq!(c.ciphertext(id3).unwrap().as_deref(), Some(&b"CMS"[..]));
        assert_eq!(c.message(id3).unwrap().unwrap().signature, ENCRYPTED);
        // Gardé comme pièce `smime.p7m` avant le lot D3a : à examiner de nouveau.
        let old = BodyExtra {
            attachments: vec![AttachmentInfo {
                index: 1,
                name: "smime.p7m".into(),
                content_type: "application/pkcs7-mime".into(),
                size: 9,
            }],
            ..extra
        };
        c.save_body("a", "INBOX", 3, "moi@x", "", &old).unwrap();
        assert_eq!(c.message(id3).unwrap().unwrap().signature, NOT_EXAMINED);
        assert_eq!(c.ciphertext(id3).unwrap(), None);
        c.delete_message("a", "INBOX", 3).unwrap();
        assert!(c.body("a", "INBOX", 3).unwrap().is_none());
        assert!(c.imap_ref(id3).is_none());
    }

    #[test]
    fn pim_items() {
        let mut c = Cache::in_memory().unwrap();
        let book = PimCollection {
            account: "a".into(),
            url: "https://d/ab/".into(),
            kind: "contacts".into(),
            name: "Contacts".into(),
            color: String::new(),
            components: String::new(),
        };
        c.pim_set_collections("a", "contacts", std::slice::from_ref(&book)).unwrap();
        let item =
            PimItem { id: "a|x".into(), url: "https://d/ab/x.vcf".into(), etag: "1".into(), raw: "BEGIN:VCARD".into(), data: "{}".into() };
        c.pim_replace_items("a", "contacts", &book.url, std::slice::from_ref(&item)).unwrap();
        assert_eq!(c.pim_collections().unwrap(), vec![book]);
        assert_eq!(c.pim_data("contacts").unwrap(), vec!["{}"]);
        assert_eq!(c.pim_get("a|x").unwrap().unwrap().2, item);
        c.pim_set_collections("a", "contacts", &[]).unwrap();
        assert!(c.pim_data("contacts").unwrap().is_empty(), "carnet disparu : contenu retiré");
    }

    /// Cache avec une boîte de réception et un dossier « Envoyés ».
    fn with_sent_folder() -> Cache {
        let mut c = Cache::in_memory().unwrap();
        c.set_accounts(&[Account { id: "a".into(), name: "A".into(), email: "a@x".into(), color: "#000".into() }]).unwrap();
        c.save_folders("a", &[folder("a", "INBOX", FolderRole::Inbox, None, 0), folder("a", "Sent", FolderRole::Sent, None, 0)]).unwrap();
        c
    }

    fn sent_extra(to: &[&str], cc: &[&str]) -> BodyExtra {
        BodyExtra {
            to_list: to.iter().map(ToString::to_string).collect(),
            cc_list: cc.iter().map(ToString::to_string).collect(),
            ..BodyExtra::default()
        }
    }

    #[test]
    fn j13_destinataires_des_messages_envoyes_collectes() {
        let mut c = with_sent_folder();
        c.upsert_headers("a", "Sent", &[header(1, 100, true), header(2, 200, true)]).unwrap();
        c.upsert_headers("a", "INBOX", &[header(3, 300, true)]).unwrap();
        let extra = sent_extra(&["paul@y.fr", "lea@z.fr"], &["Marc@W.fr"]);
        c.save_body("a", "Sent", 1, "Paul Martin <paul@y.fr>", "<p>1</p>", &extra).unwrap();
        // Même corps gardé une seconde fois (message relu) : compté une seule fois.
        c.save_body("a", "Sent", 1, "Paul Martin <paul@y.fr>", "<p>1</p>", &extra).unwrap();
        c.save_body("a", "Sent", 2, "paul@y.fr", "<p>2</p>", &sent_extra(&["paul@y.fr"], &[])).unwrap();
        // Message reçu : ses destinataires (nous) ne sont pas collectés.
        c.save_body("a", "INBOX", 3, "a@x", "<p>3</p>", &sent_extra(&["a@x", "autre@v.fr"], &[])).unwrap();
        let mut found = c.collected_addresses().unwrap();
        found.sort_by(|x, y| x.email.cmp(&y.email));
        let summary: Vec<(&str, &str, u32, i64)> = found.iter().map(|a| (a.email.as_str(), a.name.as_str(), a.sent, a.last)).collect();
        assert_eq!(summary, [("Marc@W.fr", "", 1, 100), ("lea@z.fr", "", 1, 100), ("paul@y.fr", "Paul Martin", 2, 200)]);
    }

    #[test]
    fn j13_envoi_note_et_adresse_ecartee() {
        let mut c = with_sent_folder();
        let revision = c.addresses_revision();
        c.note_sent_to("a", &[("Léa".into(), "lea@z.fr".into())], 500).unwrap();
        assert!(c.addresses_revision() > revision, "la complétion relit la liste");
        assert_eq!(c.collected_addresses().unwrap().first().map(|a| (a.name.as_str(), a.sent, a.last)), Some(("Léa", 0, 500)));
        // Écartée : retirée, et sa copie trouvée ensuite dans « Envoyés » ne la ramène pas.
        c.forget_address(" LEA@z.fr ").unwrap();
        assert_eq!(c.collected_addresses().unwrap(), Vec::<CollectedAddress>::new());
        c.upsert_headers("a", "Sent", &[header(1, 600, true)]).unwrap();
        c.save_body("a", "Sent", 1, "lea@z.fr", "<p>1</p>", &sent_extra(&["lea@z.fr"], &[])).unwrap();
        assert_eq!(c.collected_addresses().unwrap(), Vec::<CollectedAddress>::new(), "écartée malgré la copie envoyée");
        // L'utilisateur lui écrit de nouveau : elle revient.
        c.note_sent_to("a", &[(String::new(), "lea@z.fr".into())], 700).unwrap();
        assert_eq!(c.collected_addresses().unwrap().len(), 1, "un nouvel envoi la ramène");
    }

    #[test]
    fn j13_adresses_retirees_avec_leur_compte() {
        let mut c = with_sent_folder();
        c.note_sent_to("a", &[("Paul".into(), "paul@y.fr".into()), (String::new(), "lea@z.fr".into())], 100).unwrap();
        c.note_sent_to("b", &[(String::new(), "Paul@Y.fr".into())], 200).unwrap();
        let summary = |c: &Cache| {
            let mut found: Vec<(String, String, i64)> =
                c.collected_addresses().unwrap().into_iter().map(|a| (a.email.to_lowercase(), a.name, a.last)).collect();
            found.sort();
            found
        };
        assert_eq!(
            summary(&c),
            [("lea@z.fr".to_string(), String::new(), 100), ("paul@y.fr".to_string(), "Paul".to_string(), 200)],
            "une adresse des deux comptes n'apparaît qu'une fois"
        );
        let revision = c.addresses_revision();
        c.delete_account("a").unwrap();
        assert!(c.addresses_revision() > revision, "la complétion relit la liste");
        assert_eq!(summary(&c), [("paul@y.fr".to_string(), String::new(), 200)], "écrite aussi depuis « b » : gardée");
        c.delete_account("b").unwrap();
        assert_eq!(c.collected_addresses().unwrap(), Vec::<CollectedAddress>::new(), "plus aucun compte : plus rien");
    }

    #[test]
    fn j13_historique_repris_a_la_migration() {
        let dir = std::env::temp_dir().join(format!("librix-j13-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cache.db");
        {
            let mut c = Cache::open(&path).unwrap();
            c.set_accounts(&[Account { id: "a".into(), name: "A".into(), email: "a@x".into(), color: "#000".into() }]).unwrap();
            c.save_folders("a", &[folder("a", "Sent", FolderRole::Sent, None, 0)]).unwrap();
            c.upsert_headers("a", "Sent", &[header(1, 100, true)]).unwrap();
            c.save_body("a", "Sent", 1, "\"Dupont, Marie\" <m@x.fr>", "<p>1</p>", &sent_extra(&["m@x.fr"], &[])).unwrap();
            // Cache de la version 3 : table sans compte, à refaire.
            c.conn
                .execute_batch(
                    "DROP TABLE collected_addresses;
                     CREATE TABLE collected_addresses (key TEXT PRIMARY KEY, email TEXT, name TEXT, sent INTEGER, last INTEGER);
                     PRAGMA user_version = 3;",
                )
                .unwrap();
        }
        let c = Cache::open(&path).unwrap();
        let found = c.collected_addresses().unwrap();
        assert_eq!(found.iter().map(|a| (a.email.as_str(), a.name.as_str(), a.sent)).collect::<Vec<_>>(), [("m@x.fr", "Dupont, Marie", 1)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_items_are_replaced_in_one_block() {
        let mut c = Cache::in_memory().unwrap();
        let item =
            |id: &str| PimItem { id: id.into(), url: String::new(), etag: String::new(), raw: "BEGIN:VCARD".into(), data: "{}".into() };
        c.pim_put("contacts", "local", "local:contacts", &item("local|a")).unwrap();
        c.pim_put("calendar", "local", "local:calendar", &item("local|b")).unwrap();
        c.pim_put("contacts", "autre", "https://d/ab/", &item("autre|x")).unwrap();
        c.pim_replace_account("local", &[("contacts".into(), "local:contacts".into(), item("local|c"))]).unwrap();
        let ids: Vec<String> = c.pim_items_of("local").unwrap().into_iter().map(|(_, _, i)| i.id).collect();
        assert_eq!(ids, vec!["local|c"]);
        assert!(c.pim_get("autre|x").unwrap().is_some(), "les autres comptes ne sont pas touchés");
    }

    #[test]
    fn renamed_folders_keep_their_messages() {
        let mut c = Cache::in_memory().unwrap();
        c.upsert_headers("a", "Clients", &[header(1, 10, true)]).unwrap();
        c.upsert_headers("a", "Clients/Client A", &[header(2, 20, true)]).unwrap();
        c.upsert_headers("a", "ClientsVIP", &[header(3, 30, true)]).unwrap();
        let id = c.list("a", "Clients/Client A").unwrap()[0].id;
        c.rename_path("a", "Clients", "Archives/Clients", '/').unwrap();
        assert_eq!(c.cached_uids("a", "Archives/Clients").unwrap(), vec![1]);
        assert_eq!(c.cached_uids("a", "Archives/Clients/Client A").unwrap(), vec![2]);
        assert_eq!(c.cached_uids("a", "ClientsVIP").unwrap(), vec![3], "nom voisin intact");
        assert_eq!(c.imap_ref(id).unwrap().mailbox, "Archives/Clients/Client A");
    }

    #[test]
    fn b6_renommage_suivi_par_restaurer_et_les_actions_en_attente() {
        // Un message supprimé, un déplacement interrompu ou en attente vers un
        // dossier, une copie d'envoi en attente : tous suivent son renommage.
        let mut c = Cache::in_memory().unwrap();
        c.trash_origins_put("a", "Clients/Client A", &["<m1@x.fr>".into()], 0).unwrap();
        c.sent_push(&PendingSent { id: 0, account: "a".into(), mailbox: "Clients".into(), date: 0, raw: b"x".to_vec() }).unwrap();
        let source = ImapRef { account: "b".into(), mailbox: "INBOX".into(), uid: 4 };
        c.journal_save(&JournalRow { key: 1, source, target: "a:Clients/Client A".into(), message_id: None, copied: false }).unwrap();
        let action = |arg: &str| PendingAction {
            id: 0,
            kind: "move".into(),
            account: "a".into(),
            mailbox: "INBOX".into(),
            uids: vec![4],
            arg: arg.into(),
            value: false,
        };
        c.pending_push(&action("a:Clients")).unwrap();
        c.pending_push(&action("a:ClientsVIP")).unwrap();

        c.rename_path("a", "Clients", "Archives/Clients", '/').unwrap();

        assert_eq!(c.trash_origins("a", "<m1@x.fr>").unwrap(), ["Archives/Clients/Client A"]);
        assert_eq!(c.sent_pending().unwrap()[0].mailbox, "Archives/Clients");
        assert_eq!(c.journal_rows().unwrap()[0].target, "a:Archives/Clients/Client A");
        let args: Vec<String> = c.pending_actions().unwrap().into_iter().map(|a| a.arg).collect();
        assert_eq!(args, ["a:Archives/Clients", "a:ClientsVIP"], "nom voisin intact");
    }

    #[test]
    fn identifiant_provisoire_jamais_reattribue() {
        let mut c = Cache::in_memory().unwrap();
        let provisional = c.fresh_id();
        let real = c.id_for(ImapRef { account: "a".into(), mailbox: "Drafts".into(), uid: 7 });
        assert_ne!(provisional, real, "Y1 : le brouillon et le message ne partagent pas de numéro");
        assert!(c.imap_ref(provisional).is_none());
    }

    #[test]
    fn changement_de_serveur_efface_les_actions_en_attente() {
        let mut c = Cache::in_memory().unwrap();
        let source = ImapRef { account: "a".into(), mailbox: "INBOX".into(), uid: 4 };
        let row = JournalRow { key: 1, source, target: "b:INBOX".into(), message_id: None, copied: true };
        c.journal_save(&row).unwrap();
        let other = ImapRef { account: "b".into(), mailbox: "INBOX".into(), uid: 2 };
        c.journal_save(&JournalRow { key: 2, source: other.clone(), target: "a:Archive".into(), ..row.clone() }).unwrap();
        c.journal_save(&JournalRow { key: 3, source: other, target: "c:INBOX".into(), ..row }).unwrap();
        let action = PendingAction {
            id: 0,
            kind: "move".into(),
            account: "a".into(),
            mailbox: "INBOX".into(),
            uids: vec![4],
            arg: "a:Trash".into(),
            value: true,
        };
        c.pending_push(&action).unwrap();
        c.delete_account("a").unwrap();
        assert_eq!(c.pending_count().unwrap(), 0, "Y6 : actions de l'ancien serveur effacées");
        let keys: Vec<u64> = c.journal_rows().unwrap().iter().map(|r| r.key).collect();
        assert_eq!(keys, vec![3], "seuls les déplacements sans rapport avec le compte restent");
    }

    #[test]
    fn journal_pending_and_search() {
        let mut c = Cache::in_memory().unwrap();
        let source = ImapRef { account: "a".into(), mailbox: "INBOX".into(), uid: 4 };
        let row = JournalRow { key: 3, source, target: "b:INBOX".into(), message_id: Some("<x@y>".into()), copied: false };
        c.journal_save(&row).unwrap();
        c.journal_save(&JournalRow { copied: true, ..row.clone() }).unwrap();
        assert_eq!(c.journal_rows().unwrap(), vec![JournalRow { copied: true, ..row }]);
        c.journal_remove(3).unwrap();
        assert_eq!(c.journal_rows().unwrap().len(), 0);

        let action = PendingAction {
            id: 0,
            kind: "flag".into(),
            account: "a".into(),
            mailbox: "INBOX".into(),
            uids: vec![4, 9],
            arg: "\\Seen".into(),
            value: true,
        };
        c.pending_push(&action).unwrap();
        let stored = c.pending_actions().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].uids, vec![4, 9]);
        assert_eq!(c.pending_count().unwrap(), 2);
        c.pending_remove(stored[0].id).unwrap();
        assert_eq!(c.pending_count().unwrap(), 0);

        c.upsert_headers("a", "INBOX", &[header(1, 10, false)]).unwrap();
        let q = |text: &str| SearchQuery::parse(text).unwrap();
        let found = c.search(&q("sujet 1"), 10).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].folder_id, "a:INBOX");
        assert_eq!(c.search(&q("100%"), 10).unwrap().len(), 0);
    }

    #[test]
    fn e7_recherche_par_criteres() {
        let mut c = Cache::in_memory().unwrap();
        let mut later = header(3, 2_000_000_000, false);
        later.flags.flagged = true;
        c.upsert_headers("a", "INBOX", &[header(1, 10, false), header(2, 20, true), later]).unwrap();
        let uids = |c: &mut Cache, text: &str| -> Vec<u32> {
            let mut found: Vec<u32> = c.search(&SearchQuery::parse(text).unwrap(), 10).unwrap().iter().map(|m| m.uid).collect();
            found.sort_unstable();
            found
        };
        assert_eq!(uids(&mut c, "est:nonlu"), [1, 3]);
        assert_eq!(uids(&mut c, "est:lu"), [2]);
        assert_eq!(uids(&mut c, "est:suivi"), [3]);
        assert_eq!(uids(&mut c, "avec:pj"), [2]);
        assert_eq!(uids(&mut c, "objet:\"sujet 3\""), [3]);
        assert_eq!(uids(&mut c, "de:marie est:nonlu -\"sujet 1\""), [3]);
        assert_eq!(uids(&mut c, "de:paul"), Vec::<u32>::new());
        assert_eq!(uids(&mut c, "avant:01/01/2000"), [1, 2]);
        assert_eq!(uids(&mut c, "après:2030-01-01"), [3]);
        assert_eq!(uids(&mut c, ""), Vec::<u32>::new(), "sans critère : rien");
        // Les caractères spéciaux de LIKE sont cherchés tels quels.
        assert_eq!(uids(&mut c, "de:_"), Vec::<u32>::new());
    }

    #[test]
    fn et_etiquettes_gardees_posees_et_cherchees() {
        let mut c = Cache::in_memory().unwrap();
        let mut tagged = header(1, 10, false);
        tagged.flags.keywords = vec!["$label1".into(), "travail".into()];
        c.upsert_headers("a", "INBOX", &[tagged, header(2, 20, false)]).unwrap();
        assert_eq!(c.header("a", "INBOX", 1).unwrap().unwrap().flags.keywords, ["$label1", "travail"]);
        assert!(c.list("a", "INBOX").unwrap().iter().any(|m| m.flags.keywords == ["$label1", "travail"]));

        // Posée et retirée localement, casse ignorée, sans doublon.
        c.set_flag("a", "INBOX", 2, "$Label4", true).unwrap();
        c.set_flag("a", "INBOX", 2, "$label4", true).unwrap();
        assert_eq!(c.header("a", "INBOX", 2).unwrap().unwrap().flags.keywords, ["$Label4"]);
        c.set_flag("a", "INBOX", 1, "Travail", false).unwrap();
        assert_eq!(c.header("a", "INBOX", 1).unwrap().unwrap().flags.keywords, ["$label1"]);
        // Drapeau système inconnu : rien.
        c.set_flag("a", "INBOX", 1, "\\Draft", true).unwrap();
        assert_eq!(c.header("a", "INBOX", 1).unwrap().unwrap().flags.keywords, ["$label1"]);

        // Recherche : mot-clé entier seulement.
        let uids = |c: &mut Cache, text: &str| -> Vec<u32> {
            let mut found: Vec<u32> = c.search(&SearchQuery::parse(text).unwrap(), 10).unwrap().iter().map(|m| m.uid).collect();
            found.sort_unstable();
            found
        };
        assert_eq!(uids(&mut c, "étiquette:$label1"), [1]);
        assert_eq!(uids(&mut c, "étiquette:$label"), Vec::<u32>::new());
        assert_eq!(uids(&mut c, "label:$LABEL4"), [2]);

        // Relues sur le serveur : remplacées.
        let flags = Flags { keywords: vec!["$label2".into()], ..Flags::default() };
        c.update_flags("a", "INBOX", &[(1, flags)]).unwrap();
        assert_eq!(c.header("a", "INBOX", 1).unwrap().unwrap().flags.keywords, ["$label2"]);
    }

    #[test]
    fn uidvalidity_reset() {
        let mut c = Cache::in_memory().unwrap();
        assert_eq!(c.uid_validity("a", "INBOX").unwrap(), None);
        c.set_uid_validity("a", "INBOX", 7).unwrap();
        c.upsert_headers("a", "INBOX", &[header(1, 10, true)]).unwrap();
        c.reset_folder("a", "INBOX").unwrap();
        assert_eq!(c.cached_uids("a", "INBOX").unwrap().len(), 0);
        assert_eq!(c.uid_validity("a", "INBOX").unwrap(), Some(7));
    }

    #[test]
    fn copie_envoyee_en_attente() {
        // Relecture complète n° 11 : la copie d'un message envoyé attend le
        // retour du serveur IMAP, et compte parmi les actions en attente.
        let mut c = Cache::in_memory().unwrap();
        let copy =
            PendingSent { id: 0, account: "a".into(), mailbox: "Sent".into(), date: 1_800_000_000, raw: b"Subject: x\r\n\r\nok".to_vec() };
        c.sent_push(&copy).unwrap();
        assert_eq!(c.pending_count().unwrap(), 1, "comptée en attente");
        let stored = c.sent_pending().unwrap();
        assert_eq!(stored.len(), 1, "une copie");
        assert_eq!((stored[0].mailbox.as_str(), stored[0].raw.as_slice()), ("Sent", copy.raw.as_slice()), "contenu gardé tel quel");
        c.sent_remove(stored[0].id).unwrap();
        assert_eq!(c.pending_count().unwrap(), 0, "retirée après le dépôt");
    }

    #[test]
    fn dossier_renumerote_sans_action_en_attente() {
        // Relecture complète n° 2 : après une renumérotation, une action en
        // attente ou un déplacement interrompu viserait d'autres messages.
        let mut c = Cache::in_memory().unwrap();
        let action = |mailbox: &str| PendingAction {
            id: 0,
            kind: "flag".into(),
            account: "a".into(),
            mailbox: mailbox.into(),
            uids: vec![42],
            arg: "\\Seen".into(),
            value: true,
        };
        c.pending_push(&action("INBOX")).unwrap();
        c.pending_push(&action("Archives")).unwrap();
        let source = ImapRef { account: "a".into(), mailbox: "INBOX".into(), uid: 42 };
        c.journal_save(&JournalRow { key: 1, source, target: "b:INBOX".into(), message_id: None, copied: true }).unwrap();
        c.reset_folder("a", "INBOX").unwrap();
        let left: Vec<String> = c.pending_actions().unwrap().into_iter().map(|a| a.mailbox).collect();
        assert_eq!(left, ["Archives"], "seules les actions des autres dossiers restent");
        assert!(c.journal_rows().unwrap().is_empty(), "déplacement interrompu oublié avec les anciens UID");
    }

    #[test]
    fn vs1_status_mark_follows_uidvalidity() {
        let mut c = Cache::in_memory().unwrap();
        // Sans UIDVALIDITY enregistré : rien n'est mémorisé.
        c.set_status_mark("a", "INBOX", "12/2/40/7/-").unwrap();
        assert_eq!(c.status_mark("a", "INBOX").unwrap(), None);

        c.set_uid_validity("a", "INBOX", 7).unwrap();
        c.set_status_mark("a", "INBOX", "12/2/40/7/-").unwrap();
        assert_eq!(c.status_mark("a", "INBOX").unwrap().as_deref(), Some("12/2/40/7/-"));
        // Même UIDVALIDITY : gardée ; autre UIDVALIDITY : oubliée.
        c.set_uid_validity("a", "INBOX", 7).unwrap();
        assert!(c.status_mark("a", "INBOX").unwrap().is_some());
        c.set_uid_validity("a", "INBOX", 8).unwrap();
        assert_eq!(c.status_mark("a", "INBOX").unwrap(), None);
        // Dossier vidé : oubliée aussi.
        c.set_status_mark("a", "INBOX", "1/0/2/8/-").unwrap();
        c.reset_folder("a", "INBOX").unwrap();
        assert_eq!(c.status_mark("a", "INBOX").unwrap(), None);
    }

    #[test]
    fn modseq_state_follows_uidvalidity() {
        let mut c = Cache::in_memory().unwrap();
        // Sans UIDVALIDITY enregistré : rien n'est mémorisé.
        c.set_modseq_state("a", "INBOX", Some(10), 3).unwrap();
        assert_eq!(c.modseq_state("a", "INBOX").unwrap(), None);

        c.set_uid_validity("a", "INBOX", 7).unwrap();
        assert_eq!(c.modseq_state("a", "INBOX").unwrap(), None);
        c.set_modseq_state("a", "INBOX", Some(715_194_045_007), 3).unwrap();
        assert_eq!(c.modseq_state("a", "INBOX").unwrap(), Some((715_194_045_007, Some(3))));

        // Même UIDVALIDITY : conservé ; autre UIDVALIDITY : oublié.
        c.set_uid_validity("a", "INBOX", 7).unwrap();
        assert_eq!(c.modseq_state("a", "INBOX").unwrap(), Some((715_194_045_007, Some(3))));
        c.set_uid_validity("a", "INBOX", 8).unwrap();
        assert_eq!(c.modseq_state("a", "INBOX").unwrap(), None);
        assert_eq!(c.uid_validity("a", "INBOX").unwrap(), Some(8));

        // Dossier vidé : oublié aussi.
        c.set_modseq_state("a", "INBOX", Some(20), 0).unwrap();
        c.reset_folder("a", "INBOX").unwrap();
        assert_eq!(c.modseq_state("a", "INBOX").unwrap(), None);

        // `None` efface.
        c.set_modseq_state("a", "INBOX", Some(30), 1).unwrap();
        c.set_modseq_state("a", "INBOX", None, 1).unwrap();
        assert_eq!(c.modseq_state("a", "INBOX").unwrap(), None);
    }

    /// Dossier de test propre au test `name`.
    fn g4_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lx-g4-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("cache.sqlite")
    }

    /// Contenu des fichiers de la base (principal et journal), pour y chercher du texte en clair.
    fn g4_bytes(path: &Path) -> Vec<u8> {
        let mut all = std::fs::read(path).unwrap();
        all.extend(std::fs::read(sibling(path, "-wal")).unwrap_or_default());
        all
    }

    fn g4_contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn h1_reponse_gardee_par_version() {
        let mut c = Cache::in_memory().unwrap();
        c.answer_put("a", "uid-1", "", "accepted", 2).unwrap();
        assert_eq!(c.answer_for("a", "uid-1", "", 2).unwrap().as_deref(), Some("accepted"), "même version");
        assert_eq!(c.answer_for("a", "uid-1", "", 1).unwrap().as_deref(), Some("accepted"), "version plus ancienne");
        assert_eq!(c.answer_for("a", "uid-1", "", 3).unwrap(), None, "invitation modifiée depuis");
        assert_eq!(c.answer_for("b", "uid-1", "", 2).unwrap(), None, "autre compte");
        assert_eq!(c.answer_for("a", "uid-1", "20261127T100000", 2).unwrap(), None, "autre occurrence");
        c.answer_put("a", "uid-1", "", "declined", 2).unwrap();
        assert_eq!(c.answer_for("a", "uid-1", "", 2).unwrap().as_deref(), Some("declined"), "réponse changée");
    }

    #[test]
    fn g4_copies_de_secours() {
        let mut c = Cache::in_memory().unwrap();
        c.backup_put("compose-1", "{\"a\":1}").unwrap();
        c.backup_put("principale:7", "{}").unwrap();
        c.backup_put("compose-1", "{\"a\":2}").unwrap();
        assert_eq!(
            c.backups().unwrap(),
            vec![("compose-1".to_string(), "{\"a\":2}".to_string()), ("principale:7".to_string(), "{}".to_string())],
            "une copie par clé, la dernière"
        );
        assert!(c.backup_remove("compose-1").unwrap(), "retirée");
        assert!(!c.backup_remove("compose-1").unwrap(), "déjà retirée");
    }

    #[test]
    fn g4_cle_relue() {
        let key = CacheKey::random().unwrap();
        assert_eq!(CacheKey::from_hex(&key.to_hex()), Some(key.clone()), "aller-retour hexadécimal");
        assert_eq!(key.to_hex().len(), 64, "64 caractères");
        assert!(CacheKey::from_hex("abc").is_none(), "trop courte");
        assert!(CacheKey::from_hex(&"zz".repeat(32)).is_none(), "pas hexadécimale");
        assert_eq!(format!("{key:?}"), "CacheKey(..)", "jamais affichée");
    }

    #[test]
    fn g4_cache_chiffre() {
        let path = g4_file("chiffre");
        let key = CacheKey::random().unwrap();
        {
            let mut c = Cache::open_encrypted(&path, &key).unwrap();
            c.upsert_headers("a", "INBOX", &[header(7, 70, false)]).unwrap();
        }
        assert!(!is_plain(&path), "en-tête chiffré");
        assert!(!g4_contains(&g4_bytes(&path), b"Sujet 7"), "objet absent du fichier");
        let c = Cache::open_encrypted(&path, &key).unwrap();
        assert_eq!(c.cached_uids("a", "INBOX").unwrap(), vec![7], "relu avec la clé");
        drop(c);
        let other = CacheKey::random().unwrap();
        assert!(matches!(Cache::open_encrypted(&path, &other), Err(OpenError::Unreadable)), "autre clé : illisible");
        assert!(Cache::open(&path).is_err(), "sans clé : illisible");
    }

    #[test]
    fn g4_ancien_cache_chiffre_au_passage() {
        let path = g4_file("ancien");
        {
            let mut c = Cache::open(&path).unwrap();
            c.upsert_headers("a", "INBOX", &[header(3, 30, true)]).unwrap();
        }
        assert!(is_plain(&path), "cache d'avant le lot G4 : en clair");
        let key = CacheKey::random().unwrap();
        let c = Cache::open_encrypted(&path, &key).unwrap();
        assert_eq!(c.cached_uids("a", "INBOX").unwrap(), vec![3], "messages repris");
        let version: i64 = c.conn.query_row("PRAGMA user_version", params![], |r| r.get(0)).unwrap();
        assert_eq!(version, 5, "version du schéma reprise (5 depuis le lot O)");
        drop(c);
        assert!(!is_plain(&path), "fichier remplacé par sa copie chiffrée");
        assert!(!g4_contains(&g4_bytes(&path), b"Sujet 3"), "plus rien en clair");
        assert!(!sibling(&path, "-chiffrement").exists(), "copie provisoire remplacée");
    }

    #[test]
    fn u1_en_tetes_de_discussion_gardes_relus_et_regroupes() {
        let mut c = Cache::in_memory().unwrap();
        let thread = |id: &str, parents: &[&str]| ThreadHeaders {
            message_id: id.into(),
            parents: parents.iter().map(|p| (*p).to_string()).collect(),
            recipients: vec!["moi@example.com".into()],
        };
        let mut first = header(1, 100, true);
        first.thread = Some(thread("a@x", &[]));
        c.upsert_headers("acc", "INBOX", &[first, header(2, 200, false)]).unwrap();
        // Relu sans en-têtes de discussion (drapeaux, déplacement) : ceux du cache restent.
        c.upsert_headers("acc", "INBOX", &[header(1, 100, false)]).unwrap();
        assert_eq!(c.missing_thread_headers("acc", "INBOX", 10).unwrap(), [2]);
        // Réponse envoyée, dans un autre dossier, relue en arrière-plan.
        c.upsert_headers("acc", "Sent", &[header(7, 150, true)]).unwrap();
        c.set_thread_headers("acc", "Sent", &[(7, thread("b@x", &["a@x"]))]).unwrap();
        c.set_thread_headers("acc", "INBOX", &[(2, ThreadHeaders::default())]).unwrap();
        assert!(c.missing_thread_headers("acc", "INBOX", 10).unwrap().is_empty(), "sans en-têtes : pas redemandé");
        let own = HashSet::from(["moi@example.com".to_string()]);
        let found = c.conversations("acc", &own).unwrap();
        assert_eq!(found.to_vec(), [("INBOX".to_string(), 1, 0), ("Sent".to_string(), 7, 0), ("INBOX".to_string(), 2, 1)]);
        assert_eq!(c.conversations("autre", &own).unwrap().to_vec(), Vec::<(String, u32, usize)>::new());
        // Gardé tant que le compte ne change pas (relecture du lot U1)…
        assert!(Arc::ptr_eq(&found, &c.conversations("acc", &own).unwrap()), "pas recalculé");
        // … recalculé dès qu'un message change, même dans un autre dossier.
        c.set_thread_headers("acc", "Sent", &[(7, thread("b@x", &[]))]).unwrap();
        let again = c.conversations("acc", &own).unwrap();
        assert!(!Arc::ptr_eq(&found, &again));
        assert_eq!(again.to_vec(), [("INBOX".to_string(), 1, 0), ("Sent".to_string(), 7, 1), ("INBOX".to_string(), 2, 2)]);
    }

    fn entry(state: OutboxState, due_at: i64, data: &str) -> OutboxEntry<'_> {
        OutboxEntry { account: "a1", send_key: "", state, due_at, origin: "", data }
    }

    #[test]
    fn be1_messages_programmes() {
        let mut c = Cache::in_memory().unwrap();
        let tard = c.outbox_put(&entry(OutboxState::Scheduled, 2_000, "{\"b\":1}")).unwrap().expect("déposé");
        let tot = c.outbox_put(&entry(OutboxState::Scheduled, 1_000, "{\"a\":1}")).unwrap().expect("déposé");
        let all = c.outbox_scheduled().unwrap();
        assert_eq!(all.iter().map(|r| r.id).collect::<Vec<_>>(), vec![tot, tard], "du plus proche au plus lointain");
        assert_eq!(c.outbox_next_due().unwrap(), Some(1_000));
        assert!(c.outbox_claim(999).unwrap().is_none(), "aucun dont l'heure est passée");
        assert!(c.outbox_reschedule(tard, 500).unwrap());
        let pris = c.outbox_claim(1_500).unwrap().expect("à envoyer");
        assert_eq!((pris.id, pris.state, pris.data.as_str()), (tard, OutboxState::Scheduled, "{\"b\":1}"), "le plus en retard d'abord");
        // Confié à un fil d'envoi : listé « en cours » (lot BE3), ni modifiable, ni rendu une seconde fois.
        let listed = c.outbox_scheduled().unwrap();
        assert_eq!(
            listed.iter().map(|r| (r.id, r.state)).collect::<Vec<_>>(),
            [(tard, OutboxState::Sending), (tot, OutboxState::Scheduled)]
        );
        assert!(c.outbox_take(tard).unwrap().is_none());
        assert!(!c.outbox_reschedule(tard, 0).unwrap());
        assert_eq!(c.outbox_claim(1_500).unwrap().map(|r| r.id), Some(tot));
        assert!(c.outbox_claim(1_500).unwrap().is_none(), "jamais confié deux fois");
        c.outbox_done(tard).unwrap();
        let autre = c.outbox_put(&entry(OutboxState::Scheduled, 3_000, "{}")).unwrap().expect("déposé");
        assert_eq!(c.outbox_take(autre).unwrap().map(|r| r.id), Some(autre));
        assert!(c.outbox_take(autre).unwrap().is_none(), "jamais rendu deux fois");
        c.outbox_put(&entry(OutboxState::Scheduled, 4_000, "{}")).unwrap();
        c.delete_account("a1").unwrap();
        assert!(c.outbox_scheduled().unwrap().is_empty(), "compte retiré : ses messages programmés aussi");
        assert_eq!(c.outbox_next_due().unwrap(), None);
    }

    #[test]
    fn be1_envoi_retenu_annule_ou_parti_jamais_les_deux() {
        let mut c = Cache::in_memory().unwrap();
        let held = OutboxEntry { account: "a1", send_key: "k1", state: OutboxState::Held, due_at: 100, origin: "compose-1", data: "{}" };
        assert!(c.outbox_put(&held).unwrap().is_some());
        assert!(c.outbox_put(&held).unwrap().is_none(), "même clé d'envoi : le même message envoyé deux fois, refusé");
        assert!(c.outbox_cancel("autre").unwrap().is_none(), "clé inconnue");
        assert!(c.outbox_cancel("").unwrap().is_none(), "clé vide : rien à annuler");
        assert!(c.outbox_scheduled().unwrap().is_empty(), "un envoi retenu n'est pas un message programmé");
        assert_eq!(c.outbox_cancel("k1").unwrap().map(|r| r.state), Some(OutboxState::Held));
        assert!(c.outbox_claim(1_000).unwrap().is_none(), "annulé : ne part pas");
        // Clé libérée par l'annulation ; une fois confié à un fil d'envoi, plus annulable.
        assert!(c.outbox_put(&held).unwrap().is_some());
        assert!(c.outbox_claim(1_000).unwrap().is_some());
        assert!(c.outbox_cancel("k1").unwrap().is_none(), "déjà parti");
    }

    #[test]
    fn be1_copie_de_secours_cachee_tant_que_le_message_attend() {
        let mut c = Cache::in_memory().unwrap();
        c.backup_put("compose-1", "un").unwrap();
        c.backup_put("compose-2", "deux").unwrap();
        let held = OutboxEntry { account: "a1", send_key: "k1", state: OutboxState::Held, due_at: 100, origin: "compose-1", data: "{}" };
        let id = c.outbox_put(&held).unwrap().expect("déposé");
        let keys = |c: &Cache| c.backups().unwrap().into_iter().map(|(key, _)| key).collect::<Vec<_>>();
        assert_eq!(keys(&c), ["compose-2"], "message en attente : sa copie n'est pas reproposée");
        c.outbox_claim(1_000).unwrap().expect("à envoyer");
        assert_eq!(keys(&c), ["compose-2"], "en cours d'envoi : pas davantage");
        c.outbox_done(id).unwrap();
        assert_eq!(keys(&c), ["compose-1", "compose-2"], "envoi échoué : la copie est de nouveau proposée");
    }

    #[test]
    fn be2_envois_interrompus_repris_pour_verification() {
        let mut c = Cache::in_memory().unwrap();
        c.backup_put("compose-1", "copie").unwrap();
        let avec = OutboxEntry { account: "a1", send_key: "k1", state: OutboxState::Held, due_at: 100, origin: "compose-1", data: "{}" };
        c.outbox_put(&avec).unwrap();
        c.outbox_put(&entry(OutboxState::Scheduled, 100, "{}")).unwrap();
        let attend = c.outbox_put(&entry(OutboxState::Scheduled, 9_000, "{}")).unwrap().expect("déposé");
        assert!(c.outbox_claim(1_000).unwrap().is_some());
        assert!(c.outbox_claim(1_000).unwrap().is_some());
        // Arrêt pendant les deux envois, puis redémarrage : repris tout de suite,
        // avec la raison (la boîte d'envoi les vérifie avant de les renvoyer).
        c.outbox_recover("interrompu").unwrap();
        assert!(c.backups().unwrap().is_empty(), "repris par la boîte d'envoi : sa copie n'est pas reproposée");
        let repris: Vec<(OutboxState, String)> =
            std::iter::from_fn(|| c.outbox_claim(1_000).unwrap()).map(|r| (r.state, r.last_error)).collect();
        assert_eq!(repris, [(OutboxState::Retry, "interrompu".to_string()), (OutboxState::Retry, "interrompu".to_string())]);
        let waiting = c.outbox_scheduled().unwrap().into_iter().filter(|r| r.state == OutboxState::Scheduled).map(|r| r.id);
        assert_eq!(waiting.collect::<Vec<_>>(), vec![attend], "celui qui attendait attend");
    }

    #[test]
    fn be2_nouvel_essai_puis_echec_rendu_une_fois() {
        let mut c = Cache::in_memory().unwrap();
        let id = c.outbox_put(&entry(OutboxState::Held, 100, "{}")).unwrap().expect("déposé");
        let pris = c.outbox_claim(100).unwrap().expect("à envoyer");
        assert_eq!((pris.attempts, pris.last_error.as_str()), (0, ""));
        // Échec passager : nouvel essai plus tard, listé, modifiable.
        c.outbox_retry(id, 160, "réseau coupé").unwrap();
        assert!(c.outbox_claim(150).unwrap().is_none(), "pas avant son heure");
        assert_eq!(c.outbox_next_due().unwrap(), Some(160));
        let listed = c.outbox_scheduled().unwrap();
        assert_eq!(listed.iter().map(|r| (r.state, r.attempts)).collect::<Vec<_>>(), [(OutboxState::Retry, 1)]);
        // Réseau revenu : part sans attendre son heure.
        assert!(c.outbox_retry_now(120).unwrap());
        assert!(!c.outbox_retry_now(120).unwrap(), "déjà à l'heure");
        let repris = c.outbox_claim(120).unwrap().expect("repris");
        assert_eq!((repris.state, repris.attempts, repris.last_error.as_str()), (OutboxState::Retry, 1, "réseau coupé"));
        // Échec définitif : ni repris, ni listé ; rendu une seule fois.
        c.outbox_fail(id, "refusé").unwrap();
        assert!(c.outbox_claim(10_000).unwrap().is_none());
        assert_eq!(c.outbox_scheduled().unwrap(), Vec::<OutboxRow>::new());
        let rendus = c.outbox_take_failed().unwrap();
        assert_eq!(rendus.iter().map(|r| (r.id, r.last_error.as_str())).collect::<Vec<_>>(), [(id, "refusé")]);
        assert!(c.outbox_take_failed().unwrap().is_empty(), "jamais rendu deux fois");
    }

    #[test]
    fn be2_etat_inconnu_jamais_envoye() {
        assert_eq!(OutboxState::parse("retry"), OutboxState::Retry);
        assert_eq!(OutboxState::parse("état d'une version future"), OutboxState::Failed);
    }

    fn index_entry(source: &IndexSource, body: &str) -> IndexEntry {
        IndexEntry {
            account: source.account.clone(),
            path: source.path.clone(),
            uid: source.uid,
            subject: source.subject.clone(),
            sender: source.sender.clone(),
            recipients: source.recipients.clone(),
            body: body.into(),
            had_body: source.html.is_some(),
        }
    }

    #[test]
    fn vt2_index_suit_le_cache() {
        let mut c = Cache::in_memory().unwrap();
        c.upsert_headers("acc", "INBOX", &[header(1, 100, false), header(2, 200, false)]).unwrap();
        // Sans corps en cache : objet et expéditeur indexés.
        let pending = c.index_pending(0, 10).unwrap();
        assert_eq!(pending.iter().map(|s| (s.uid, s.html.is_some())).collect::<Vec<_>>(), [(1, false), (2, false)]);
        let entries: Vec<IndexEntry> = pending.iter().map(|s| index_entry(s, "")).collect();
        assert_eq!(c.index_put(&entries).unwrap(), 2);
        assert_eq!(c.index_pending(0, 10).unwrap(), Vec::<IndexSource>::new(), "à jour");
        assert_eq!(c.index_match("marie").unwrap().len(), 2, "expéditeur");
        assert_eq!(c.index_match("sujet").unwrap().len(), 2, "objet, sans majuscule");
        // Relecture des en-têtes sans changement : rien à refaire.
        c.upsert_headers("acc", "INBOX", &[header(1, 100, true)]).unwrap();
        assert_eq!(c.index_pending(0, 10).unwrap(), Vec::<IndexSource>::new(), "drapeaux changés : index inchangé");
        // Corps arrivé : le document est refait, avec le corps.
        c.save_body("acc", "INBOX", 1, "moi@x.fr", "<p>Réunion jeudi</p>", &BodyExtra::default()).unwrap();
        let pending = c.index_pending(0, 10).unwrap();
        assert_eq!(pending.iter().map(|s| (s.uid, s.html.is_some())).collect::<Vec<_>>(), [(1, true)]);
        // Lu sans corps juste avant son arrivée : laissé pour le passage suivant.
        let stale = IndexEntry { had_body: false, ..index_entry(&pending[0], "") };
        assert_eq!(c.index_put(&[stale]).unwrap(), 0);
        assert_eq!(c.index_put(&[index_entry(&pending[0], "Réunion jeudi")]).unwrap(), 1);
        assert_eq!(c.index_match("reunion").unwrap(), [("acc".to_string(), "INBOX".to_string(), 1)], "sans accent");
        // Message supprimé : retiré de l'index, et jamais réindexé.
        c.delete_messages("acc", "INBOX", &[1]).unwrap();
        assert_eq!(c.index_match("reunion").unwrap().len(), 0);
        assert_eq!(c.index_match("marie").unwrap().len(), 1);
        assert_eq!(c.index_put(&[index_entry(&pending[0], "Réunion jeudi")]).unwrap(), 0, "supprimé depuis sa lecture");
        assert_eq!(c.index_stats().unwrap().0, 1);
        // Compte retiré : tout son index aussi.
        c.delete_account("acc").unwrap();
        assert_eq!(c.index_stats().unwrap().0, 0);
    }

    #[test]
    fn vt2_corps_chiffre_jamais_indexe() {
        let mut c = Cache::in_memory().unwrap();
        c.upsert_headers("acc", "INBOX", &[header(3, 100, false)]).unwrap();
        let extra = BodyExtra { ciphertext: b"chiffre".to_vec(), ..BodyExtra::default() };
        c.save_body("acc", "INBOX", 3, "moi@x.fr", "<p>secret</p>", &extra).unwrap();
        let pending = c.index_pending(0, 10).unwrap();
        assert_eq!(pending.iter().map(|s| (s.uid, s.html.is_some())).collect::<Vec<_>>(), [(3, false)], "corps chiffré : pas lu");
    }

    /// Cache de trois messages indexés (lot VT3) : corps du premier en
    /// cache, destinataire du deuxième connu par l'index seulement.
    fn vt3_cache() -> Cache {
        let mut c = Cache::in_memory().unwrap();
        c.upsert_headers("acc", "INBOX", &[header(1, 100, false), header(2, 200, false), header(3, 300, false)]).unwrap();
        c.save_body("acc", "INBOX", 1, "moi@x.fr", "<p>Réunion de chantier jeudi</p>", &BodyExtra::default()).unwrap();
        let entries: Vec<IndexEntry> = c
            .index_pending(0, 10)
            .unwrap()
            .iter()
            .map(|s| match s.uid {
                1 => index_entry(s, "Réunion de chantier jeudi"),
                2 => IndexEntry { recipients: "Paul Martin paul@chantier.fr".into(), ..index_entry(s, "") },
                _ => index_entry(s, ""),
            })
            .collect();
        assert_eq!(c.index_put(&entries).unwrap(), 3);
        c
    }

    fn vt3_uids(c: &mut Cache, text: &str) -> Vec<u32> {
        let mut found: Vec<u32> = c.search(&SearchQuery::parse(text).unwrap(), 10).unwrap().iter().map(|m| m.uid).collect();
        found.sort_unstable();
        found
    }

    #[test]
    fn vt3_mots_cherches_aussi_dans_le_corps() {
        let mut c = vt3_cache();
        assert_eq!(vt3_uids(&mut c, "chantier"), [1, 2], "corps du 1, destinataire du 2");
        assert_eq!(vt3_uids(&mut c, "reunion"), [1], "accents ignorés");
        assert_eq!(vt3_uids(&mut c, "réuni"), [1], "début de mot");
        assert_eq!(vt3_uids(&mut c, "\"de chantier\""), [1], "phrase");
        assert_eq!(vt3_uids(&mut c, "-jeudi"), [2, 3], "mot exclu, trouvé dans le corps");
        // Comme avant : n'importe où dans l'objet, l'expéditeur ou l'aperçu.
        assert_eq!(vt3_uids(&mut c, "ujet 3"), [3]);
        assert_eq!(vt3_uids(&mut c, "arie"), [1, 2, 3]);
        // `à:` : destinataires connus par l'index, message jamais ouvert.
        assert_eq!(vt3_uids(&mut c, "à:paul"), [2]);
        assert_eq!(vt3_uids(&mut c, "à:jeudi"), Vec::<u32>::new(), "colonne des destinataires seulement");
    }

    #[test]
    fn vt3_syntaxe_de_l_index_jamais_interpretee() {
        let mut c = vt3_cache();
        for text in ["\"", "*", "chantier*", "chantier OR jeudi", "NEAR(chantier jeudi)", "subject:chantier", "-", "^jeudi", "a\"b", "()"] {
            assert!(c.search(&SearchQuery::parse(text).unwrap_or_default(), 10).is_ok(), "{text}");
        }
        assert_eq!(vt3_uids(&mut c, "chantier OR samedi"), Vec::<u32>::new(), "OR est un mot comme un autre");
    }

    #[test]
    fn vt3_resultats_par_pages() {
        let mut c = Cache::in_memory().unwrap();
        // Deux messages à la même date : départagés par leur rang.
        let headers: Vec<Header> = (1..=5).map(|uid| header(uid, if uid == 3 { 200 } else { i64::from(uid) * 100 }, false)).collect();
        c.upsert_headers("acc", "INBOX", &headers).unwrap();
        let query = SearchQuery::parse("sujet").unwrap();
        let mut seen = Vec::new();
        let mut after = None;
        let mut pages = 0;
        loop {
            let page = c.search_page(&query, after, 2).unwrap();
            assert!(page.results.len() <= 2);
            seen.extend(page.results.iter().map(|m| m.uid));
            pages += 1;
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
        assert_eq!(pages, 3);
        assert_eq!(seen, [5, 4, 3, 2, 1], "plus récents d'abord, sans doublon ni oubli");
    }

    #[test]
    fn vt3_messages_sans_corps_comptes() {
        let mut c = vt3_cache();
        let first = c.search_page(&SearchQuery::parse("chantier").unwrap(), None, 10).unwrap();
        assert_eq!(first.without_body, 2);
        assert_eq!(first.next, None);
        // Sans mot (critères seuls), rien à dire.
        assert_eq!(c.search_page(&SearchQuery::parse("est:nonlu").unwrap(), None, 10).unwrap().without_body, 0);
    }

    #[test]
    fn sp2_signalement_appris_puis_retourne_puis_oublie() {
        let mut c = Cache::in_memory().unwrap();
        c.upsert_headers("acc", "INBOX", &[header(1, 100, false)]).unwrap();
        let source = c.spam_source("acc", "INBOX", 1).unwrap().unwrap();
        assert_eq!(source.key, "INBOX/1", "sans Message-ID : sa place");
        assert_eq!(source.message_id, None);
        assert_eq!(source.html, None);
        assert!(!source.verified_signature);
        assert_eq!(c.spam_source("acc", "INBOX", 99).unwrap(), None);
        let tokens = vec!["gagnez".to_string(), "from:x@y.fr".to_string()];
        assert!(c.spam_learn("acc", "k1", true, &tokens).unwrap());
        assert!(!c.spam_learn("acc", "k1", true, &tokens).unwrap(), "même sens : rien de plus");
        assert_eq!(c.spam_totals().unwrap(), (1, 0));
        let counts = |c: &Cache| c.spam_counts(&tokens).unwrap();
        assert_eq!(counts(&c)[0], crate::spam::TokenCount { spam: 1, ham: 0 });
        // Signalé ensuite comme légitime : retiré des indésirables, appris de l'autre côté.
        assert!(c.spam_learn("acc", "k1", false, &tokens).unwrap());
        assert_eq!(c.spam_totals().unwrap(), (0, 1));
        assert_eq!(counts(&c)[0], crate::spam::TokenCount { spam: 0, ham: 1 });
        c.spam_learn("acc", "k2", true, &tokens[..1]).unwrap();
        assert_eq!(counts(&c), [crate::spam::TokenCount { spam: 1, ham: 1 }, crate::spam::TokenCount { spam: 0, ham: 1 }]);
        assert_eq!(c.spam_counts(&["inconnu".to_string()]).unwrap(), [crate::spam::TokenCount::default()]);
        // Sauvegarde : relue telle quelle, comptes des jetons recalculés.
        let saved = c.spam_trained().unwrap();
        assert_eq!(saved.len(), 2);
        assert!(c.spam_known("acc", "k1").unwrap() && !c.spam_known("acc", "k9").unwrap());
        let mut other = Cache::in_memory().unwrap();
        other.spam_learn("autre", "x", true, &["vieux".to_string()]).unwrap();
        other.spam_replace(&saved).unwrap();
        assert_eq!(other.spam_trained().unwrap(), saved);
        assert_eq!(other.spam_counts(&tokens).unwrap(), counts(&c));
        assert_eq!(
            other.spam_counts(&["vieux".to_string()]).unwrap(),
            [crate::spam::TokenCount::default()],
            "ancien apprentissage remplacé"
        );
        // Sauvegarde trop grosse : le modèle reste borné, les jetons vus une
        // seule fois partent d'abord.
        let many: Vec<SpamTrained> = (0..2500)
            .map(|i| SpamTrained {
                account: "acc".into(),
                key: format!("m{i}"),
                spam: i % 2 == 0,
                tokens: vec![format!("rare{i}"), "commun".into()],
            })
            .collect();
        let mut bounded = Cache::in_memory().unwrap();
        bounded.spam_replace_within(&many, 100).unwrap();
        let left: i64 = bounded.conn.query_row("SELECT COUNT(*) FROM spam_tokens", params![], |r| r.get(0)).unwrap();
        assert_eq!(left, 1, "seul le jeton vu plusieurs fois reste");
        assert_eq!(bounded.spam_counts(&["commun".to_string()]).unwrap(), [crate::spam::TokenCount { spam: 1250, ham: 1250 }]);
        assert_eq!(bounded.spam_trained().unwrap().len(), 2500, "tous les signalements gardés");
        // « Annuler » : le message k2 n'a jamais rien appris.
        assert!(c.spam_unlearn("acc", "k2").unwrap());
        assert!(!c.spam_unlearn("acc", "k2").unwrap());
        assert_eq!(counts(&c)[0], crate::spam::TokenCount { spam: 0, ham: 1 });
        c.spam_forget().unwrap();
        assert_eq!(c.spam_totals().unwrap(), (0, 0));
        assert_eq!(counts(&c)[0], crate::spam::TokenCount::default());
    }

    #[test]
    fn sp3_corps_signature_et_adresses_ecrites() {
        let mut c = Cache::in_memory().unwrap();
        c.upsert_headers("acc", "INBOX", &[header(1, 100, false)]).unwrap();
        let extra = BodyExtra {
            message_id: "abc@x".into(),
            signature: r#"{"verdict":"verified"}"#.into(),
            sender_check: "dmarc".into(),
            ..BodyExtra::default()
        };
        c.save_body("acc", "INBOX", 1, "moi@x.fr", "<p>Bonjour</p>", &extra).unwrap();
        let source = c.spam_source("acc", "INBOX", 1).unwrap().unwrap();
        assert_eq!(source.html.as_deref(), Some("<p>Bonjour</p>"));
        assert!(source.verified_signature);
        assert_eq!(source.sender_check, "dmarc");
        assert!(!c.written_to("Paul@Example.fr").unwrap());
        // Démarrage à partir des dossiers : les plus récents, lus seulement si demandé.
        c.upsert_headers("acc", "INBOX", &[header(2, 300, true), header(3, 200, false)]).unwrap();
        assert_eq!(c.recent_uids("acc", "INBOX", false, 10).unwrap(), [2, 3, 1]);
        assert_eq!(c.recent_uids("acc", "INBOX", true, 10).unwrap(), [2]);
        assert_eq!(c.recent_uids("acc", "INBOX", false, 1).unwrap(), [2]);
    }

    #[test]
    fn be1_messages_programmes_d_une_version_precedente_repris() {
        sqlcipher_ready();
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE scheduled_sends (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, account TEXT NOT NULL, send_at INTEGER NOT NULL, data TEXT NOT NULL);
             INSERT INTO scheduled_sends (account, send_at, data) VALUES ('a1', 2000, 'tard'), ('a2', 1000, 'tot');",
        )
        .unwrap();
        let mut c = Cache::init(conn).unwrap();
        let rows = c.outbox_scheduled().unwrap();
        assert_eq!(
            rows.iter().map(|r| (r.account.as_str(), r.due_at, r.data.as_str())).collect::<Vec<_>>(),
            [("a2", 1_000, "tot"), ("a1", 2_000, "tard")]
        );
        let old = "SELECT COUNT(*) FROM sqlite_master WHERE name = 'scheduled_sends'";
        let left: i64 = c.conn.query_row(old, params![], |r| r.get(0)).unwrap();
        assert_eq!(left, 0, "ancienne table retirée : la reprise ne se refait pas");
        assert_eq!(c.outbox_claim(1_500).unwrap().map(|r| r.data), Some("tot".to_string()));
    }

    #[test]
    fn rl_relance_suivie_puis_annulee_par_une_reponse() {
        let mut c = Cache::in_memory().unwrap();
        let row = |id: &str, due: i64| FollowUpRow {
            account: "a1".into(),
            message_id: id.into(),
            due,
            sent_at: 1_000,
            subject: "Devis".into(),
            recipients: vec!["marie@example.com".into(), "paul@example.com".into()],
        };
        c.follow_up_put(&row("tard@x.fr", 9_000)).unwrap();
        c.follow_up_put(&row("tot@x.fr", 5_000)).unwrap();
        c.follow_up_put(&row("tard@x.fr", 8_000)).unwrap();
        let all = c.follow_ups().unwrap();
        assert_eq!(all, vec![row("tot@x.fr", 5_000), row("tard@x.fr", 8_000)], "la plus proche d'abord, échéance remplacée");

        // Copie dans « Éléments envoyés », puis une réponse dans la boîte de réception.
        let sent = Header {
            thread: Some(ThreadHeaders { message_id: "tot@x.fr".into(), parents: vec![], recipients: vec!["marie@example.com".into()] }),
            ..header(7, 1_000, true)
        };
        c.upsert_headers("a1", "Sent", &[sent]).unwrap();
        let copy = c.copy_of("a1", "tot@x.fr").unwrap().expect("copie en cache");
        assert_eq!((copy.mailbox.as_str(), copy.uid), ("Sent", 7));
        let info = c.sent_info(&copy).unwrap().expect("en-têtes");
        assert_eq!((info.message_id.as_str(), info.recipients.as_slice()), ("tot@x.fr", &["marie@example.com".to_string()][..]));
        assert!(!c.has_reply("a1", "tot@x.fr").unwrap(), "sa propre copie n'est pas une réponse");

        let reply = Header {
            thread: Some(ThreadHeaders {
                message_id: "re@y.fr".into(),
                parents: vec!["debut@x.fr".into(), "tot@x.fr".into()],
                recipients: vec![],
            }),
            ..header(3, 2_000, false)
        };
        c.upsert_headers("a1", "INBOX", &[reply]).unwrap();
        assert!(c.has_reply("a1", "tot@x.fr").unwrap());
        assert!(!c.has_reply("a2", "tot@x.fr").unwrap(), "par compte");
        assert!(!c.has_reply("a1", "ot@x.fr").unwrap(), "identifiant entier, pas une partie");
        assert!(!c.has_reply("a1", "").unwrap());

        assert!(c.follow_up_remove("a1", "tot@x.fr").unwrap());
        assert!(!c.follow_up_remove("a1", "tot@x.fr").unwrap(), "déjà retirée");
        c.delete_account("a1").unwrap();
        assert!(c.follow_ups().unwrap().is_empty(), "compte retiré : ses relances aussi");
    }

    #[test]
    fn s10_accuses_de_lecture_notes() {
        let mut c = Cache::in_memory().unwrap();
        assert!(!c.receipt_done("a1", "<m@x.fr>").unwrap());
        c.receipt_done_put("a1", "<m@x.fr>", 1_000_000_000).unwrap();
        assert!(c.receipt_done("a1", "<m@x.fr>").unwrap());
        assert!(!c.receipt_done("a2", "<m@x.fr>").unwrap(), "par compte");
        // Les notes de plus de deux ans sont oubliées.
        c.receipt_done_put("a1", "<n@x.fr>", 1_000_000_000 + 3 * 365 * 86_400).unwrap();
        assert!(!c.receipt_done("a1", "<m@x.fr>").unwrap());
        c.delete_account("a1").unwrap();
        assert!(!c.receipt_done("a1", "<n@x.fr>").unwrap(), "compte retiré");
    }
}
