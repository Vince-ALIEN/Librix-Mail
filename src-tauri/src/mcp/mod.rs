//! Accès des assistants IA par MCP (lot MCP1).
//!
//! Lancé avec `--mcp`, l'exécutable de Librix Mail devient un serveur MCP
//! sur stdio, sans fenêtre : un assistant (Mistral Vibe, en ligne de
//! commande ou dans Vibe Desktop) y cherche et lit les messages gardés dans
//! le cache local, en lecture seule. Aucun port réseau n'est ouvert : c'est
//! l'assistant qui lance le serveur, sous le compte de l'utilisateur.
//!
//! Paramètres › Assistants IA règle l'accès (désactivé par défaut) et les
//! comptes ouverts, et déclare le serveur dans `~/.vibe/config.toml` ; le
//! serveur relit ce réglage à chaque appel. Voir docs/MODELE-MENACE.md.

mod drafts;
mod protocol;
mod tools;
mod vibe;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use tauri::State;

use crate::cache::Cache;
use crate::packaging::Packaging;

/// Argument qui lance le serveur MCP au lieu de l'application.
pub(crate) const ARG: &str = "--mcp";

/// Identifiant de l'application (`tauri.conf.json`) : nom du dossier de ses
/// données, que le serveur retrouve sans Tauri.
const IDENTIFIER: &str = "fr.librixmail.app";

/// Réglage gardé dans le cache chiffré.
const PREF_KEY: &str = "librix.mcp";

/// Réglage de l'accès : désactivé, aucun compte, tant que l'utilisateur ne
/// l'a pas choisi.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Settings {
    #[serde(default)]
    pub enabled: bool,
    /// Identifiants des comptes ouverts à l'accès.
    #[serde(default)]
    pub accounts: Vec<String>,
    /// Création de brouillons autorisée (lot MCP2), jamais d'envoi.
    #[serde(default)]
    pub drafts: bool,
}

impl Settings {
    /// Réglage enregistré ; désactivé s'il est absent ou illisible.
    pub(crate) fn read(cache: &Cache) -> Self {
        cache
            .prefs(&[PREF_KEY])
            .ok()
            .and_then(|found| found.into_iter().next())
            .and_then(|(_, value)| serde_json::from_str(&value).ok())
            .unwrap_or_default()
    }
}

// ------------------------------------------------------------------ serveur

/// Dossier du journal du serveur.
static LOG_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Taille du journal du serveur au-delà de laquelle il est mis de côté.
const LOG_MAX: u64 = 512 * 1024;

/// Note une ligne dans `logs/mcp.log` : l'outil appelé, jamais le contenu.
/// Fichier à part : l'application écrit `librixmail.log` en même temps.
pub(crate) fn log(text: &str) {
    let Some(dir) = LOG_DIR.get() else { return };
    let file = dir.join("mcp.log");
    if std::fs::metadata(&file).is_ok_and(|m| m.len() > LOG_MAX) {
        let _ignored = std::fs::rename(&file, dir.join("mcp.1.log"));
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    if std::fs::create_dir_all(dir).is_ok() {
        if let Ok(mut f) = options.open(file) {
            let now = jiff::Zoned::now().strftime("%Y-%m-%d %H:%M:%S").to_string();
            let _ignored = writeln!(f, "{now} [{}] {}", std::process::id(), crate::diag::clean(text));
        }
    }
}

/// Dossier des données de l'application, comme Tauri le calcule.
fn data_dir() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join(IDENTIFIER))
}

/// Sert les demandes MCP sur stdin et stdout ; rend le code de sortie.
pub(crate) fn serve() -> i32 {
    let fail = |message: &str| {
        let _ignored = writeln!(std::io::stderr().lock(), "Librix Mail (MCP) : {message}");
        1
    };
    if crate::portable::is_portable() {
        return fail("la version portable ne propose pas l'accès MCP");
    }
    let Some(data) = data_dir() else { return fail("dossier des données introuvable") };
    let _ = LOG_DIR.set(data.join("logs"));
    log(&format!("démarrage du serveur MCP de Librix Mail {}", env!("CARGO_PKG_VERSION")));
    let mut handler = tools::Tools::new(data.join("cache.sqlite"));
    let result = protocol::serve(std::io::stdin().lock(), std::io::stdout().lock(), &mut handler);
    log("arrêt");
    match result {
        Ok(()) => 0,
        Err(e) => fail(&e.to_string()),
    }
}

// ------------------------------------------------------------------ réglage (application)

/// Commande à déclarer dans Vibe ; `Err` : paquet sans accès possible.
fn launch_command() -> Result<vibe::Command, &'static str> {
    if crate::portable::is_portable() {
        return Err(tr!("La version portable ne propose pas cet accès : ses données ne s'ouvrent qu'avec le mot de passe maître."));
    }
    if Packaging::current().is_sandboxed() {
        return Err(tr!("Cet accès n'est pas encore proposé dans les versions Flatpak et Snap : leur bac à sable empêche un assistant de lancer Librix Mail."));
    }
    // AppImage : l'exécutable tourne depuis un montage temporaire ; le fichier
    // `.AppImage` lui-même reste à sa place.
    let program = match std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
        Some(image) => PathBuf::from(image),
        None => std::env::current_exe().map_err(|_| tr!("Emplacement de Librix Mail introuvable."))?,
    };
    Ok(vibe::Command { program: program.to_string_lossy().into_owned(), args: vec![ARG.to_owned()] })
}

/// État de l'accès, pour Paramètres › Assistants IA.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    /// Réglage enregistré.
    #[serde(flatten)]
    pub settings: Settings,
    /// Raison pour laquelle l'accès n'est pas proposé ici ; vide s'il l'est.
    pub unsupported: String,
    /// Dossier de configuration de Vibe trouvé (`~/.vibe`).
    pub vibe_found: bool,
    /// Fichier de configuration de Vibe.
    pub config_file: String,
    /// Serveur déclaré dans Vibe avec la bonne commande.
    pub declared: bool,
    /// Problème rencontré avec la configuration de Vibe ; vide sinon.
    pub problem: String,
}

fn config_file() -> Option<PathBuf> {
    vibe::home().map(|home| home.join("config.toml"))
}

fn status(settings: Settings) -> Status {
    let command = launch_command();
    let config = config_file();
    let vibe_found = config.as_deref().and_then(Path::parent).is_some_and(Path::is_dir);
    let (declared, problem) = match (&config, &command) {
        (Some(file), Ok(command)) if vibe_found => match vibe::declared(file) {
            Ok(found) => (found.as_ref() == Some(command), String::new()),
            Err(e) => (false, e),
        },
        _ => (false, String::new()),
    };
    Status {
        settings,
        unsupported: command.err().unwrap_or_default().to_owned(),
        vibe_found,
        config_file: config.map_or_default(|c| c.display().to_string()),
        declared,
        problem,
    }
}

/// Déclare le serveur dans Vibe s'il est activé, le retire sinon. Sans
/// dossier `~/.vibe` (Vibe jamais lancé), rien n'est créé.
fn sync_vibe(settings: &Settings) -> Result<(), String> {
    let Some(config) = config_file() else { return Ok(()) };
    if !config.parent().is_some_and(Path::is_dir) {
        return Ok(());
    }
    let command = launch_command();
    match (settings.enabled, &command) {
        (true, Ok(command)) => vibe::update(&config, Some(command)),
        _ => vibe::update(&config, None),
    }
}

/// Au démarrage : reprise des brouillons demandés par un assistant (lot MCP2),
/// sauf en mode portable (aucun accès MCP).
pub(crate) fn start_drafts(app: tauri::AppHandle, cache_path: PathBuf) {
    if !crate::portable::is_portable() {
        drafts::start(app, cache_path);
    }
}

/// Au démarrage : accès activé, la déclaration dans Vibe suit l'emplacement
/// actuel de l'application (déplacée, ou mise à jour ailleurs).
pub(crate) fn refresh_at_startup(cache: &std::sync::Mutex<Cache>) {
    let settings = Settings::read(&crate::router::lock_cache(cache));
    if settings.enabled {
        if let Err(e) = sync_vibe(&settings) {
            crate::diag::report(&e);
        }
    }
}

/// État de l'accès MCP.
#[tauri::command]
pub(crate) async fn mcp_status(state: State<'_, crate::AppState>) -> Result<Status, String> {
    let cache = std::sync::Arc::clone(&state.cache);
    tauri::async_runtime::spawn_blocking(move || status(Settings::read(&crate::router::lock_cache(&cache))))
        .await
        .map_err(|e| e.to_string())
}

/// Active ou coupe l'accès MCP, avec les comptes ouverts ; rend le nouvel état.
#[tauri::command]
pub(crate) async fn mcp_set(
    state: State<'_, crate::AppState>,
    enabled: bool,
    accounts: Vec<String>,
    drafts: bool,
) -> Result<Status, String> {
    let cache = std::sync::Arc::clone(&state.cache);
    tauri::async_runtime::spawn_blocking(move || {
        let known: Vec<String> = crate::router::lock_cache(&cache).accounts()?.into_iter().map(|a| a.id).collect();
        let accounts: Vec<String> = accounts.into_iter().filter(|a| known.contains(a)).collect();
        let settings = Settings { enabled: enabled && launch_command().is_ok(), accounts, drafts };
        let value = serde_json::to_string(&settings).map_err(|e| e.to_string())?;
        crate::router::lock_cache(&cache).pref_set(PREF_KEY, Some(&value))?;
        crate::diag::report(&format_args!(
            "accès MCP {} ({} compte(s), brouillons {})",
            if settings.enabled { "activé" } else { "désactivé" },
            settings.accounts.len(),
            if settings.drafts { "autorisés" } else { "refusés" }
        ));
        let synced = sync_vibe(&settings);
        let mut out = status(settings);
        if let Err(e) = synced {
            out.problem = e;
        }
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp1_identifiant_de_tauri() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap();
        assert_eq!(conf["identifier"], IDENTIFIER, "dossier des données retrouvé par le serveur");
    }

    #[test]
    fn mcp1_reglage_desactive_par_defaut() {
        let cache = Cache::in_memory().unwrap();
        assert_eq!(Settings::read(&cache), Settings::default());
        assert!(!Settings::default().enabled);
    }

    #[test]
    fn mcp1_reglage_relu() {
        let mut cache = Cache::in_memory().unwrap();
        cache.pref_set(PREF_KEY, Some(r#"{"enabled":true,"accounts":["a1"]}"#)).unwrap();
        assert_eq!(
            Settings::read(&cache),
            Settings { enabled: true, accounts: vec!["a1".into()], drafts: false },
            "réglage du lot MCP1 : brouillons refusés"
        );
        cache.pref_set(PREF_KEY, Some("illisible")).unwrap();
        assert!(!Settings::read(&cache).enabled, "illisible : désactivé");
    }
}
