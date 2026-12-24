// Fenêtres secondaires : un message seul, ou la rédaction d'un message.
import {
  FluentProvider,
  Link,
  Toast,
  ToastBody,
  ToastTitle,
  ToastTrigger,
  Toaster,
  useId,
  useToastController,
} from "@fluentui/react-components";
import { LibrixSpinner } from "./components/LibrixSpinner";
import { useCallback, useEffect, useState } from "react";
import { api, runningInTauri } from "./api";
import { t } from "./i18n";
import { loadLabels, loadSettings } from "./settings";
import { labelsOf } from "./labels";
import { LabelChips, LabelMenuList, labelState } from "./components/Labels";
import { answerInvitation, applyInvitation } from "./invitation";
import { ActionBar } from "./components/ActionBar";
import { Compose } from "./components/Compose";
import { ReadingPane } from "./components/ReadingPane";
import { ShortcutsDialog } from "./components/ShortcutsDialog";
import { isHelpKey, shortcutFor, type ShortcutId } from "./shortcuts";
import { UnsubscribeBar } from "./components/UnsubscribeBar";
import { UNSUBSCRIBED, unsubscribeOffer } from "./unsubscribe";
import { draftInit, newDraft, replyDraft, type ComposeInit } from "./compose";
import { withViews } from "./body-views";
import { useThemeMode } from "./theme";
import type { Account, AttachmentInfo, AttachmentInput, Draft, Folder, FolderRole, Message } from "./types";
import { closeThisWindow, notifyMain, openComposeWindow, openPreviewWindow, setThisWindowTitle, takeComposeInit } from "./windows";
import { logShownError } from "./error-log";
import { saveAttachments as saveAttachmentsAs } from "./attachments-save";

/** Raccourcis qui agissent dans chaque fenêtre secondaire, montrés par son aide (lot IF7). */
const COMPOSE_HELP: readonly ShortcutId[] = ["send", "saveDraft", "emoji", "help"];
const MESSAGE_HELP: readonly ShortcutId[] = ["print", "link", "help"];

/**
 * Aide de la fenêtre (lot IF7) : F1 partout, « ? » hors d'un champ de saisie,
 * comme dans la fenêtre principale ; pas par-dessus un dialogue.
 */
function useHelp(only: readonly ShortcutId[]) {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as Element | null;
      const typing = target?.closest?.("input, textarea, select, [contenteditable]");
      if (!isHelpKey(e) && (typing || shortcutFor(e) !== "help")) return;
      if (document.querySelector("[role='dialog'], [role='alertdialog'], [role='menu']")) return;
      e.preventDefault();
      setOpen(true);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  return open ? <ShortcutsDialog only={only} textEmojis={only.includes("emoji")} onClose={() => setOpen(false)} /> : null;
}

export default function Popup({ params }: { params: URLSearchParams }) {
  const theme = useThemeMode();
  const compose = params.get("view") === "compose";
  const help = useHelp(compose ? COMPOSE_HELP : MESSAGE_HELP);
  return (
    <FluentProvider theme={theme.theme} className={theme.className}>
      <div className="popup-root">
        {help}
        {compose ? (
          <ComposeWindow composeKey={params.get("key") ?? ""} draftId={params.has("draft") ? Number(params.get("draft")) : null} />
        ) : (
          <MessageWindow id={Number(params.get("id"))} dark={theme.dark} />
        )}
      </div>
    </FluentProvider>
  );
}

function useNotify() {
  const toasterId = useId("toaster");
  const { dispatchToast } = useToastController(toasterId);
  const notify = useCallback(
    (title: string, body?: string, intent: "success" | "error" | "info" = "success", options?: { closable?: boolean }) => {
      // Toute erreur montrée est aussi notée au journal (0.8.1).
      if (intent === "error") logShownError(title, body);
      dispatchToast(
        <Toast>
          <ToastTitle
            action={
              options?.closable ? (
                <ToastTrigger>
                  <Link>{t("Fermer")}</Link>
                </ToastTrigger>
              ) : undefined
            }
          >
            {title}
          </ToastTitle>
          {body && <ToastBody>{body}</ToastBody>}
        </Toast>,
        // Erreurs affichées plus longtemps : elles demandent souvent une action.
        { intent, timeout: intent === "error" ? 8000 : 6000 },
      );
    },
    [dispatchToast],
  );
  return { toaster: <Toaster toasterId={toasterId} position="bottom-end" />, notify };
}

/** Un message dans sa propre fenêtre, avec la même barre d'actions. */
function MessageWindow({ id, dark }: { id: number; dark: boolean }) {
  const { toaster, notify } = useNotify();
  const [message, setMessage] = useState<Message | null>(null);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [folders, setFolders] = useState<Folder[]>([]);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    api.getMessage(id).then((m) => {
      setMessage(m);
      void setThisWindowTitle(m.subject || t("(sans objet)"));
    }, (e) => setError(String(e)));
    api.listAccounts().then(setAccounts).catch(() => {});
    api.listFolders().then((l) => setFolders(l.folders)).catch(() => {});
  }, [id]);

  const fail = (e: unknown) => notify(t("Erreur"), String(e), "error");

  /** Déplacement ou suppression : la fenêtre n'a plus d'objet, on la ferme. */
  const moved = async (job: Promise<unknown>) => {
    try {
      await job;
      await notifyMain({ type: "moved", ids: [id] });
      await closeThisWindow();
    } catch (e) {
      fail(e);
    }
  };

  const toggle = async (kind: "seen" | "flagged") => {
    if (!message) return;
    const on = !message.flags[kind];
    try {
      if (kind === "seen") await api.setSeen([id], on);
      else await api.setFlagged([id], on);
      setMessage({ ...message, flags: { ...message.flags, [kind]: on } });
      void notifyMain({ type: "flags", ids: [id] });
    } catch (e) {
      fail(e);
    }
  };

  /** Étiquettes (lot ET) : celles reçues de la fenêtre principale à l'ouverture. */
  const [labelViews] = useState(loadLabels);
  const setLabel = async (key: string, on: boolean) => {
    if (!message) return;
    try {
      await api.setLabel([id], key, on);
      const low = key.toLowerCase();
      setMessage((cur) => {
        if (!cur) return cur;
        const rest = cur.flags.keywords.filter((k) => k.toLowerCase() !== low);
        return { ...cur, flags: { ...cur.flags, keywords: on ? [...rest, key] : rest } };
      });
      void notifyMain({ type: "flags", ids: [id] });
    } catch (e) {
      fail(e);
    }
  };
  const clearLabels = async () => {
    for (const l of labelsOf(message?.flags.keywords, labelViews)) await setLabel(l.key, false);
  };

  const toRole = (role: FolderRole) => moved(api.moveToRole([id], role));

  /**
   * Supprimer : dans « Éléments supprimés », sans confirmation, brouillon
   * compris (lot IF3), comme dans la liste de la fenêtre principale. Le
   * message s'y retrouve et « Restaurer » le remet à sa place.
   */
  const remove = () => toRole("trash");

  const openAttachment = async (m: Message, a: AttachmentInfo) => {
    await api.openAttachment(m.id, a.index).catch((e) => notify(t("Ouverture impossible"), String(e), "error"));
  };
  const previewAttachment = async (m: Message, a: AttachmentInfo) => {
    await openPreviewWindow(m.id, a.index, a.name).catch((e) => notify(t("Ouverture impossible"), String(e), "error"));
  };
  const saveAttachments = (m: Message, list: AttachmentInfo[]) => saveAttachmentsAs(notify, m, list);
  const showImages = async (m: Message) => {
    try {
      setMessage(await api.showImages(m.id));
    } catch (e) {
      notify(t("Images non affichées"), String(e), "error");
    }
  };
  const checkSignature = async (m: Message, quiet: boolean) => {
    try {
      const updated = await api.checkSignature(m.id);
      setMessage((cur) => (cur && cur.id === updated.id ? updated : cur));
    } catch (e) {
      if (!quiet) notify(t("Signature non vérifiée"), String(e), "error");
    }
  };

  if (error) return <div className="popup-error">{error}</div>;
  if (!message) return <LibrixSpinner className="popup-loading" size={28} />;

  // Désabonnement de la liste (lot DS), comme dans le volet de lecture.
  const unsubscribeWay = unsubscribeOffer(message, message.flags.keywords, folders.find((f) => f.id === message.folderId)?.role);
  const unsubscribeFrom = async () => {
    try {
      await api.unsubscribe(message.id);
      setMessage((cur) => (cur && cur.id === message.id ? { ...cur, flags: { ...cur.flags, keywords: [...cur.flags.keywords, UNSUBSCRIBED] } } : cur));
      notify(t("Désabonnement demandé"));
      void notifyMain({ type: "flags", ids: [message.id] });
    } catch (e) {
      fail(e);
    }
  };

  return (
    <>
      <ReadingPane
        message={message}
        labels={<LabelChips keywords={message.flags.keywords} views={labelViews} />}
        unsubscribe={
          unsubscribeWay && (
            <UnsubscribeBar key={message.id} way={unsubscribeWay} to={message.unsubscribeTo ?? ""} onConfirm={unsubscribeFrom} />
          )
        }
        loading={false}
        selectionCount={1}
        dark={dark}
        toolbar={
          <ActionBar
            accounts={accounts}
            folders={folders}
            canReply
            selectionCount={1}
            allSeen={message.flags.seen}
            allFlagged={message.flags.flagged}
            onReply={(mode) => withViews(message).then((m) => openComposeWindow(replyDraft(mode, m, accounts)), fail)}
            onArchive={() => toRole("archive")}
            onDelete={remove}
            onMove={(folderId) => moved(api.moveMessages([id], folderId))}
            onToggleSeen={() => toggle("seen")}
            onToggleFlag={() => toggle("flagged")}
            labelMenu={
              <LabelMenuList
                views={labelViews}
                state={(key) => labelState([message.flags.keywords], key)}
                onToggle={(key, on) => void setLabel(key, on)}
                onClear={() => void clearLabels()}
              />
            }
          />
        }
        onOpenAttachment={openAttachment}
        onPreviewAttachment={previewAttachment}
        onSaveAttachments={saveAttachments}
        onShowImages={showImages}
        onCheckSignature={checkSignature}
        onAddInvitation={async (m, a) => {
          try {
            const { done, title } = await applyInvitation(m, a);
            notify(done, title);
          } catch (e) {
            notify(t("Agenda non modifié"), String(e), "error");
            return;
          }
          // Colonne Agenda et agenda de la fenêtre principale à jour (lot AG) ; hors du
          // `try` : un échec de l'avis ne dit pas que l'agenda est inchangé (audit B12).
          void notifyMain({ type: "pim" });
        }}
        onAnswerInvitation={async (m, a, answer, send, asAccount) => {
          try {
            const { done, title } = await answerInvitation(m, a, answer, send, asAccount);
            notify(done, title);
          } catch (e) {
            notify(t("Réponse non envoyée"), String(e), "error");
            return;
          }
          void notifyMain({ type: "pim" });
        }}
      />
      {toaster}
    </>
  );
}

/**
 * Rédaction dans sa propre fenêtre ; fermée après l'envoi.
 * `draftId` : brouillon enregistré à reprendre (double-clic dans « Brouillons »).
 */
function ComposeWindow({ composeKey, draftId }: { composeKey: string; draftId: number | null }) {
  const { toaster } = useNotify();
  const [init, setInit] = useState<ComposeInit | null>(() => (draftId === null ? takeComposeInit(composeKey) : null));
  const [accounts, setAccounts] = useState<Account[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    api.listAccounts().then(setAccounts).catch(() => setAccounts([]));
    if (draftId !== null) {
      api.openDraft(draftId).then((d) => {
        setInit(draftInit(d));
        void setThisWindowTitle(d.subject || t("Brouillon"));
      }, (e) => setError(String(e)));
    }
  }, [draftId]);

  if (error) return <div className="popup-error">{t("Brouillon illisible : {error}", { error })}</div>;
  if (!accounts || (draftId !== null && !init)) return <LibrixSpinner className="popup-loading" size={28} />;
  const draft = init ?? newDraft(accounts[0]?.id ?? "");

  const send = async (
    accountId: string,
    d: Draft,
    answeredId: number | null,
    attachments: AttachmentInput[],
    savedDraft: number | null,
  ) => {
    // Envoi en arrière-plan (lot E1) : la fenêtre se ferme dès que le backend a
    // le message ; la fenêtre principale annonce le résultat, ou rouvre le
    // message si l'envoi échoue.
    // Délai pour annuler l'envoi (lot W1, Paramètres › Courrier).
    const sendKey = d.sendKey;
    const delay = sendKey ? loadSettings().undoSendSeconds : 0;
    const until = await api.sendMessage(accountId, d, answeredId, attachments, savedDraft, delay);
    // Aperçu navigateur : la maquette annonce elle-même « en cours » puis le
    // résultat, dans cet ordre (la fenêtre se ferme juste après).
    if (runningInTauri) {
      await notifyMain(
        sendKey && delay > 0
          ? { type: "sending", accountId, held: { sendKey, delay, ...(until === null ? {} : { until }) } }
          : { type: "sending", accountId },
      );
    }
    await closeThisWindow();
  };

  /**
   * Envoyer plus tard (lot W2) : le message attend dans Librix Mail ; son
   * brouillon sur le serveur est supprimé (décision du 24 novembre 2026 : pas
   * de second envoi en le rouvrant d'un autre poste).
   */
  const schedule = async (
    accountId: string,
    d: Draft,
    answeredId: number | null,
    attachments: AttachmentInput[],
    savedDraft: number | null,
    sendAt: number,
  ) => {
    await api.scheduleSend(accountId, d, answeredId, attachments, sendAt);
    if (savedDraft !== null) {
      await api.discardDraft(savedDraft).catch(() => {});
      await notifyMain({ type: "draft" });
    }
    await closeThisWindow();
  };

  const discard = async (savedDraft: number | null) => {
    if (savedDraft !== null) {
      await api.discardDraft(savedDraft).catch(() => {});
      await notifyMain({ type: "draft" });
    }
    await closeThisWindow();
  };

  return (
    <>
      <Compose key={draft.key} init={draft} accounts={accounts} onSend={send} onDiscard={discard} onSchedule={schedule} />
      {toaster}
    </>
  );
}
