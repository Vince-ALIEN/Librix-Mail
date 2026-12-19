//! Déclaration du serveur MCP de Librix Mail dans la configuration de
//! Mistral Vibe (lot MCP1) : `~/.vibe/config.toml`, lu par Vibe en ligne de
//! commande et par les sessions locales de Vibe Desktop.
//!
//! Seule l'entrée `librix` de `mcp_servers` est ajoutée, remplacée ou
//! retirée ; le reste du fichier (commentaires et mise en forme compris) est
//! gardé tel quel. Le fichier est remplacé d'un coup (fichier temporaire
//! puis renommage) : Vibe ne lit jamais un fichier à moitié écrit.

use std::path::{Path, PathBuf};

use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, Value};

/// Nom du serveur dans Vibe : préfixe le nom de ses outils.
pub(crate) const SERVER_NAME: &str = "librix";

/// Dossier de configuration de Vibe : `VIBE_HOME`, sinon `~/.vibe`.
pub(crate) fn home() -> Option<PathBuf> {
    match std::env::var_os("VIBE_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => dirs::home_dir().map(|home| home.join(".vibe")),
    }
}

/// Commande qui lance le serveur : l'exécutable de Librix Mail avec `--mcp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Command {
    pub program: String,
    pub args: Vec<String>,
}

/// L'entrée `librix` est-elle déclarée, et avec quelle commande ?
pub(crate) fn declared(config: &Path) -> Result<Option<Command>, String> {
    let Some(doc) = read(config)? else { return Ok(None) };
    Ok(find(&doc))
}

/// Ajoute ou remplace l'entrée `librix` (`Some`), ou la retire (`None`).
/// Sans fichier, il est créé pour un ajout ; rien n'est fait pour un retrait.
pub(crate) fn update(config: &Path, command: Option<&Command>) -> Result<(), String> {
    let mut doc = match read(config)? {
        Some(doc) => doc,
        None if command.is_none() => return Ok(()),
        None => DocumentMut::new(),
    };
    let before = doc.to_string();
    apply(&mut doc, command);
    let after = doc.to_string();
    if after == before {
        return Ok(());
    }
    write(config, &after)
}

fn read(config: &Path) -> Result<Option<DocumentMut>, String> {
    let text = match std::fs::read_to_string(config) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(tr!("lecture de {file} impossible : {e}", file = config.display(), e = e)),
    };
    text.parse::<DocumentMut>().map(Some).map_err(|e| tr!("{file} illisible, laissé tel quel : {e}", file = config.display(), e = e))
}

fn write(config: &Path, text: &str) -> Result<(), String> {
    let failed = |e: std::io::Error| tr!("écriture de {file} impossible : {e}", file = config.display(), e = e);
    if let Some(dir) = config.parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    let mut temporary = config.as_os_str().to_owned();
    temporary.push(".librix-tmp");
    let temporary = PathBuf::from(temporary);
    std::fs::write(&temporary, text).map_err(failed)?;
    // Mêmes droits que le fichier remplacé (configuration privée de l'utilisateur).
    if let Ok(meta) = std::fs::metadata(config) {
        let _ignored = std::fs::set_permissions(&temporary, meta.permissions());
    }
    std::fs::rename(&temporary, config).map_err(|e| {
        let _ignored = std::fs::remove_file(&temporary);
        failed(e)
    })
}

/// Entrée `librix` du document, quelle que soit sa forme.
fn find(doc: &DocumentMut) -> Option<Command> {
    let command_of = |program: Option<&Value>, args: Option<&Value>| Command {
        program: program.and_then(Value::as_str).unwrap_or_default().to_owned(),
        args: args.and_then(Value::as_array).map_or_default(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
    };
    match doc.get("mcp_servers")? {
        Item::ArrayOfTables(tables) => tables
            .iter()
            .find(|t| is_ours(t.get("name").and_then(Item::as_value)))
            .map(|t| command_of(t.get("command").and_then(Item::as_value), t.get("args").and_then(Item::as_value))),
        Item::Value(Value::Array(array)) => array
            .iter()
            .filter_map(Value::as_inline_table)
            .find(|t| is_ours(t.get("name")))
            .map(|t| command_of(t.get("command"), t.get("args"))),
        _ => None,
    }
}

fn is_ours(name: Option<&Value>) -> bool {
    name.and_then(Value::as_str) == Some(SERVER_NAME)
}

/// Entrée du serveur, dans l'ordre des champs de la documentation de Vibe.
fn entry(command: &Command) -> InlineTable {
    let mut args = Array::new();
    for arg in &command.args {
        args.push(arg.as_str());
    }
    let mut table = InlineTable::new();
    table.insert("name", SERVER_NAME.into());
    table.insert("transport", "stdio".into());
    table.insert("command", command.program.as_str().into());
    table.insert("args", Value::Array(args));
    table
}

fn apply(doc: &mut DocumentMut, command: Option<&Command>) {
    match doc.get_mut("mcp_servers") {
        // `[[mcp_servers]]` : la forme de la documentation.
        Some(Item::ArrayOfTables(tables)) => {
            tables.retain(|t| !is_ours(t.get("name").and_then(Item::as_value)));
            if let Some(command) = command {
                tables.push(entry(command).into_table());
            }
        }
        // `mcp_servers = [...]` : la forme qu'écrit Vibe lui-même.
        Some(Item::Value(Value::Array(array))) => {
            array.retain(|v| !v.as_inline_table().is_some_and(|t| is_ours(t.get("name"))));
            if let Some(command) = command {
                array.push(entry(command));
            }
        }
        // Absente, ou d'une forme inattendue : remplacée seulement pour un ajout.
        _ => {
            if let Some(command) = command {
                let mut tables = ArrayOfTables::new();
                let table: Table = entry(command).into_table();
                tables.push(table);
                doc.insert("mcp_servers", Item::ArrayOfTables(tables));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command() -> Command {
        Command { program: "/Applications/Librix Mail.app/Contents/MacOS/librixmail".into(), args: vec!["--mcp".into()] }
    }

    fn edited(text: &str, command: Option<&Command>) -> String {
        let mut doc: DocumentMut = text.parse().unwrap();
        apply(&mut doc, command);
        doc.to_string()
    }

    #[test]
    fn mcp1_forme_ecrite_par_vibe() {
        let text =
            "# réglages\nactive_model = \"local\"\nmcp_servers = []\nenable_connectors = true\n\n[[providers]]\nname = \"mistral\"\n";
        let with = edited(text, Some(&command()));
        assert!(with.starts_with("# réglages\nactive_model = \"local\"\n"), "début gardé : {with}");
        assert!(with.contains("[[providers]]\nname = \"mistral\""), "suite gardée : {with}");
        let doc: DocumentMut = with.parse().unwrap();
        assert_eq!(find(&doc), Some(command()));
        assert!(with.contains(r#"name = "librix", transport = "stdio""#), "{with}");
        // Ajouté deux fois : une seule entrée.
        let twice = edited(&with, Some(&command()));
        assert_eq!(twice.matches(r#"name = "librix""#).count(), 1, "{twice}");
        // Retiré : le fichier d'origine, à la place près de la liste vide.
        assert_eq!(edited(&with, None), text);
    }

    #[test]
    fn mcp1_forme_de_la_documentation_et_autres_serveurs_gardes() {
        let text = "[[mcp_servers]]\nname = \"fetch_server\"\ntransport = \"stdio\"\ncommand = \"uvx\"\nargs = [\"mcp-server-fetch\"]\n\n[[mcp_servers]]\nname = \"librix\"\ntransport = \"stdio\"\ncommand = \"/ancien/chemin\"\n";
        let with = edited(text, Some(&command()));
        let doc: DocumentMut = with.parse().unwrap();
        assert_eq!(find(&doc), Some(command()), "ancienne entrée remplacée");
        assert!(with.contains("fetch_server"), "autre serveur gardé : {with}");
        assert_eq!(with.matches("name = \"librix\"").count(), 1, "{with}");
        let without = edited(&with, None);
        assert!(without.contains("fetch_server") && !without.contains("librix"), "{without}");
    }

    #[test]
    fn mcp1_fichier_sans_liste() {
        let with = edited("active_model = \"x\"\n", Some(&command()));
        assert_eq!(find(&with.parse().unwrap()), Some(command()));
        assert_eq!(edited("active_model = \"x\"\n", None), "active_model = \"x\"\n", "retrait sans liste : rien");
    }

    #[test]
    fn mcp1_fichier_reel_cree_modifie_retire() {
        let dir = std::env::temp_dir().join(format!("librix-vibe-{}", std::process::id()));
        let config = dir.join("config.toml");
        let _ = std::fs::remove_dir_all(&dir);
        update(&config, None).unwrap();
        assert!(!config.exists(), "rien créé pour un retrait");
        update(&config, Some(&command())).unwrap();
        assert_eq!(declared(&config).unwrap(), Some(command()));
        update(&config, None).unwrap();
        assert_eq!(declared(&config).unwrap(), None);
        std::fs::write(&config, "pas = = du toml").unwrap();
        assert!(update(&config, Some(&command())).is_err(), "fichier illisible laissé tel quel");
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "pas = = du toml");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
