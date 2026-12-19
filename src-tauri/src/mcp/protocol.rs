//! Protocole MCP sur stdio (lot MCP1) : messages JSON-RPC 2.0, un par ligne.
//!
//! Seul le strict nécessaire d'un serveur d'outils : `initialize`, `ping`,
//! `tools/list` et `tools/call`. Les notifications du client sont lues et
//! ignorées. Une ligne trop longue ou illisible reçoit une erreur JSON-RPC,
//! sans arrêter le serveur.

use std::io::{BufRead, Write};

use serde_json::{json, Value};

/// Longueur d'une ligne reçue, au plus : une demande d'outil fait quelques
/// centaines d'octets.
const MAX_LINE: usize = 256 * 1024;

/// Versions du protocole comprises, la plus récente d'abord : celle du
/// client si elle en fait partie, sinon la première.
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Codes d'erreur JSON-RPC.
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// Ce que le serveur sait faire : ses outils et leur exécution.
pub(crate) trait Handler {
    /// Consignes pour le modèle, envoyées à l'initialisation.
    fn instructions(&self) -> &'static str;
    /// Liste des outils (`tools/list`).
    fn tools(&mut self) -> Vec<Value>;
    /// Appelle un outil : son résultat en JSON, ou un message d'erreur
    /// destiné au modèle.
    ///
    /// # Errors
    /// Outil inconnu, arguments invalides, accès refusé ou cache illisible.
    fn call(&mut self, name: &str, arguments: &Value) -> Result<Value, String>;
}

/// Sert les demandes lues sur `input` jusqu'à sa fermeture.
///
/// # Errors
/// Lecture ou écriture impossible (client parti).
pub(crate) fn serve(mut input: impl BufRead, mut output: impl Write, handler: &mut dyn Handler) -> std::io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let limit = u64::try_from(MAX_LINE).unwrap_or(u64::MAX).saturating_add(1);
        let read = std::io::Read::take(&mut input, limit).read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(());
        }
        if line.len() > MAX_LINE && line.last() != Some(&b'\n') {
            // Reste de la ligne jeté jusqu'à son retour à la ligne.
            skip_line(&mut input)?;
            send(&mut output, &error(&Value::Null, INVALID_REQUEST, "message trop long"))?;
            continue;
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if let Some(reply) = answer(&line, handler) {
            send(&mut output, &reply)?;
        }
    }
}

/// Jette ce qui reste de la ligne en cours.
fn skip_line(input: &mut impl BufRead) -> std::io::Result<()> {
    loop {
        let buffer = input.fill_buf()?;
        if buffer.is_empty() {
            return Ok(());
        }
        if let Some(at) = buffer.iter().position(|b| *b == b'\n') {
            input.consume(at.saturating_add(1));
            return Ok(());
        }
        let n = buffer.len();
        input.consume(n);
    }
}

fn send(output: &mut impl Write, message: &Value) -> std::io::Result<()> {
    serde_json::to_writer(&mut *output, message)?;
    output.write_all(b"\n")?;
    output.flush()
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn result(id: &Value, result: Value) -> Value {
    let mut reply = json!({ "jsonrpc": "2.0", "id": id });
    reply["result"] = result;
    reply
}

/// Réponse à une ligne reçue ; `None` pour une notification ou une réponse
/// du client.
fn answer(line: &[u8], handler: &mut dyn Handler) -> Option<Value> {
    let Ok(message) = serde_json::from_slice::<Value>(line) else {
        return Some(error(&Value::Null, PARSE_ERROR, "JSON illisible"));
    };
    let Some(object) = message.as_object() else {
        return Some(error(&Value::Null, INVALID_REQUEST, "un objet JSON-RPC est attendu"));
    };
    let id = object.get("id").cloned();
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        // Réponse du client à une demande : le serveur n'en envoie pas.
        return id
            .filter(|_| !object.contains_key("result") && !object.contains_key("error"))
            .map(|id| error(&id, INVALID_REQUEST, "méthode absente"));
    };
    let id = id?;
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    Some(match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or_default();
            let version = VERSIONS.iter().find(|v| **v == asked).unwrap_or(&VERSIONS[0]);
            result(
                &id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "librix-mail", "title": "Librix Mail", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": handler.instructions(),
                }),
            )
        }
        "ping" => result(&id, json!({})),
        "tools/list" => result(&id, json!({ "tools": handler.tools() })),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(error(&id, INVALID_PARAMS, "nom d'outil absent"));
            };
            let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match handler.call(name, &arguments) {
                Ok(value) => {
                    let text = serde_json::to_string_pretty(&value).unwrap_or_default();
                    result(&id, json!({ "content": [{ "type": "text", "text": text }], "isError": false }))
                }
                Err(message) => result(&id, json!({ "content": [{ "type": "text", "text": message }], "isError": true })),
            }
        }
        _ => error(&id, METHOD_NOT_FOUND, "méthode inconnue"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;

    impl Handler for Echo {
        fn instructions(&self) -> &'static str {
            "consignes"
        }
        fn tools(&mut self) -> Vec<Value> {
            vec![json!({ "name": "echo" })]
        }
        fn call(&mut self, name: &str, arguments: &Value) -> Result<Value, String> {
            if name == "echo" {
                Ok(arguments.clone())
            } else {
                Err("outil inconnu".into())
            }
        }
    }

    fn run(input: &str) -> Vec<Value> {
        let mut out = Vec::new();
        serve(input.as_bytes(), &mut out, &mut Echo).unwrap();
        String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn mcp1_session_complete() {
        let replies = run(concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":"trois","method":"tools/call","params":{"name":"echo","arguments":{"a":1}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"autre"}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":5,"method":"resources/list"}"#,
        ));
        assert_eq!(replies.len(), 5, "pas de réponse à la notification ni à la ligne vide");
        assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18", "version du client gardée");
        assert_eq!(replies[0]["result"]["instructions"], "consignes");
        assert_eq!(replies[1]["result"]["tools"][0]["name"], "echo");
        assert_eq!(replies[2]["id"], "trois");
        assert_eq!(replies[2]["result"]["isError"], false);
        assert_eq!(serde_json::from_str::<Value>(replies[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap(), json!({ "a": 1 }));
        assert_eq!(replies[3]["result"]["isError"], true, "erreur d'outil rendue au modèle");
        assert_eq!(replies[4]["error"]["code"], METHOD_NOT_FOUND);
    }

    #[test]
    fn mcp1_version_inconnue_et_lignes_invalides() {
        let replies = run(concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#,
            "\n",
            "pas du JSON\n",
            "[1,2]\n",
            r#"{"jsonrpc":"2.0","id":9,"result":{}}"#,
            "\n",
        ));
        assert_eq!(replies.len(), 3, "réponse du client ignorée");
        assert_eq!(replies[0]["result"]["protocolVersion"], VERSIONS[0]);
        assert_eq!(replies[1]["error"]["code"], PARSE_ERROR);
        assert_eq!(replies[2]["error"]["code"], INVALID_REQUEST);
    }

    #[test]
    fn mcp1_ligne_trop_longue_jetee_sans_arreter() {
        let long = format!("{{\"x\":\"{}\"}}\n", "a".repeat(MAX_LINE + 10));
        let replies = run(&format!("{long}{}\n", r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#));
        assert_eq!(replies.len(), 2, "{replies:?}");
        assert_eq!(replies[0]["error"]["code"], INVALID_REQUEST);
        assert_eq!(replies[1]["id"], 2, "la ligne suivante est lue");
    }
}
