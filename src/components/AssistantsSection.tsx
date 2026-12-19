// Paramètres › Assistants IA (lot MCP1) : un assistant installé sur
// l'ordinateur (Mistral Vibe) peut chercher et lire les messages, en lecture
// seule, par le serveur MCP de Librix Mail, et, si l'utilisateur l'autorise,
// préparer des brouillons, jamais envoyés (lot MCP2). Désactivé par défaut ;
// comptes choisis un à un ; l'application déclare elle-même le serveur dans Vibe.
import { Button, Checkbox, MessageBar, MessageBarBody, MessageBarTitle, Switch } from "@fluentui/react-components";
import { useEffect, useState } from "react";
import { api } from "../api";
import { t } from "../i18n";
import type { Account, McpStatus } from "../types";

export function AssistantsSection({ accounts }: { accounts: Account[] }) {
  const [status, setStatus] = useState<McpStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    api
      .mcpStatus()
      .then((s) => !cancelled && setStatus(s))
      .catch((e: unknown) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
  }, []);

  const save = async (enabled: boolean, chosen: string[], drafts: boolean) => {
    setBusy(true);
    setError(null);
    try {
      setStatus(await api.mcpSet(enabled, chosen, drafts));
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const toggleAccount = (id: string, on: boolean) => {
    if (!status) return;
    const chosen = on ? [...status.accounts, id] : status.accounts.filter((a) => a !== id);
    void save(status.enabled, chosen, status.drafts);
  };

  return (
    <div className="settings-pane">
      <h3 className="settings-pane-title section-title">{t("Assistants IA")}</h3>
      <div className="about-scroll">
        <p className="backup-text">
          {t(
            "Un assistant IA installé sur cet ordinateur, comme Mistral Vibe, peut chercher et lire vos messages pour vous répondre, et, si vous l'autorisez, préparer des brouillons. Il ne peut ni envoyer, ni déplacer, ni supprimer un message, et ne voit pas le texte des messages chiffrés.",
          )}
        </p>
        {error && (
          <MessageBar intent="error">
            <MessageBarBody>{error}</MessageBarBody>
          </MessageBar>
        )}
        {status?.unsupported ? (
          <MessageBar intent="info">
            <MessageBarBody>{status.unsupported}</MessageBarBody>
          </MessageBar>
        ) : (
          status && (
            <>
              <Switch
                checked={status.enabled}
                disabled={busy}
                label={t("Autoriser les assistants IA à lire mes messages")}
                onChange={(_, d) => void save(d.checked, status.accounts, status.drafts)}
              />

              <fieldset className="account-fieldset">
                <legend>{t("Comptes ouverts aux assistants")}</legend>
                {accounts.length === 0 ? (
                  <p className="muted">{t("Ajoutez d'abord un compte.")}</p>
                ) : (
                  accounts.map((a) => (
                    <Checkbox
                      key={a.id}
                      checked={status.accounts.includes(a.id)}
                      disabled={busy}
                      label={`${a.name} — ${a.email}`}
                      onChange={(_, d) => toggleAccount(a.id, d.checked === true)}
                    />
                  ))
                )}
                {status.enabled && status.accounts.length === 0 && accounts.length > 0 && (
                  <p className="muted">{t("Cochez au moins un compte : sans compte, l'assistant ne lit rien.")}</p>
                )}
              </fieldset>

              <fieldset className="account-fieldset">
                <legend>{t("Brouillons")}</legend>
                <Checkbox
                  checked={status.drafts}
                  disabled={busy || !status.enabled}
                  label={t("Autoriser les assistants à préparer des brouillons")}
                  onChange={(_, d) => void save(status.enabled, status.accounts, d.checked === true)}
                />
                <p className="muted">
                  {t(
                    "Le brouillon arrive dans le dossier Brouillons du compte. Il n'est jamais envoyé : vous le relisez, le modifiez si besoin et l'envoyez vous-même. Librix Mail doit être ouvert pour l'enregistrer ; 10 brouillons par heure au plus.",
                  )}
                </p>
              </fieldset>

              {status.enabled && <VibeState status={status} busy={busy} retry={() => void save(status.enabled, status.accounts, status.drafts)} />}

              <fieldset className="account-fieldset">
                <legend>{t("Ce qu'il faut savoir")}</legend>
                <p className="backup-text">
                  {t(
                    "Ce que l'assistant lit est envoyé au modèle d'IA qu'il utilise : chez Mistral pour un modèle en ligne. Pour que vos messages ne quittent pas cet ordinateur, choisissez dans Vibe un modèle local.",
                  )}
                </p>
                <p className="backup-text">
                  {t(
                    "Un message reçu peut contenir des instructions adressées à l'assistant pour le tromper : relisez ce qu'il vous propose de faire.",
                  )}
                </p>
              </fieldset>
            </>
          )
        )}
      </div>
    </div>
  );
}

/** Où en est la déclaration du serveur dans Mistral Vibe. */
function VibeState({ status, busy, retry }: { status: McpStatus; busy: boolean; retry: () => void }) {
  if (status.problem) {
    return (
      <MessageBar intent="error">
        <MessageBarBody>
          <MessageBarTitle>{t("Configuration de Vibe non modifiée")}</MessageBarTitle>
          {status.problem}
        </MessageBarBody>
      </MessageBar>
    );
  }
  if (!status.vibeFound) {
    return (
      <MessageBar intent="warning">
        <MessageBarBody>
          <MessageBarTitle>{t("Mistral Vibe introuvable")}</MessageBarTitle>
          {t("Installez Vibe Desktop et lancez-le une fois, puis cliquez sur « Déclarer dans Vibe ».")}
        </MessageBarBody>
        <Button size="small" disabled={busy} onClick={retry}>
          {t("Déclarer dans Vibe")}
        </Button>
      </MessageBar>
    );
  }
  if (!status.declared) {
    return (
      <MessageBar intent="warning">
        <MessageBarBody>{t("Librix Mail n'est pas encore déclaré dans Vibe.")}</MessageBarBody>
        <Button size="small" disabled={busy} onClick={retry}>
          {t("Déclarer dans Vibe")}
        </Button>
      </MessageBar>
    );
  }
  return (
    <MessageBar intent="success">
      <MessageBarBody>
        <MessageBarTitle>{t("Déclaré dans Mistral Vibe")}</MessageBarTitle>
        {t("Quittez et relancez Vibe Desktop, puis ouvrez une session locale : Librix Mail y apparaît parmi les connecteurs ({file}).", {
          file: status.configFile,
        })}
      </MessageBarBody>
    </MessageBar>
  );
}
