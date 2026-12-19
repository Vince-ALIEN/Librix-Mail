//! Point d'entrée de Librix Mail : lance l'application (`librixmail_lib::run`),
//! ou son serveur MCP avec `--mcp` (`librixmail_lib::run_mcp`).

// Évite une console supplémentaire sous Windows en mode release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Serveur MCP lancé par un assistant (lot MCP1) : avant Tauri, pour ne
    // pas réveiller l'instance déjà ouverte ni ouvrir de fenêtre.
    if librixmail_lib::is_mcp_launch() {
        std::process::exit(librixmail_lib::run_mcp());
    }
    librixmail_lib::run();
}
