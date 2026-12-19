import {
  Button,
  FluentProvider,
  Link,
  Toast,
  ToastBody,
  ToastTitle,
  Toaster,
  useId,
  useToastController,
} from "@fluentui/react-components";
import { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent, type ReactNode } from "react";
import { AnswerDialog, ChoiceDialog, ConfirmDialog, NewFolderDialog, PromptDialog } from "./components/Dialogs";
import { MovePicker } from "./components/MovePicker";
import { Icon } from "./icons";
import { rememberMoveTarget } from "./move-targets";
import { ReconnectBar } from "./components/ReconnectBar";
import { listen } from "@tauri-apps/api/event";
import { api, NOTIFICATION_OPENED, runningInTauri, type NotificationTarget } from "./api";
import { backups, clearBackup } from "./drafts";
import { loadLabels, loadSettings, saveSettings, useMailSettings } from "./settings";
import { imagesTrust, withTrusted } from "./images-trust";
import { logShownError } from "./error-log";
import { labelSearch, labelsOf } from "./labels";
import { LabelChips, LabelMenuList, LabelPanel, labelState } from "./components/Labels";
import { conversationsIn, useGeneral } from "./general";
import { mergeConversations, threadRows, withConversations } from "./conversations";
import { useReminders } from "./reminders";
import { announceArrivals, announcedSeen, exemptFromRules, newRule, noteSynced, runInboxRules, settleAnnounced, type Rule } from "./rules";
import { returnDue, snooze, type LaterDeps } from "./later";
import { MDN_SENT, RECEIPT_ASK, receiptAction } from "./receipts";
import { ReceiptBar } from "./components/ReceiptBar";
import { UnsubscribeBar } from "./components/UnsubscribeBar";
import { UNSUBSCRIBED, unsubscribeOffer } from "./unsubscribe";
import { LaterDialog, LaterMenuList, LaterPanel } from "./components/Later";
import { answerInvitation, applyInvitation, eventWhen } from "./invitation";
import { announceInvitations, newInvitations } from "./invites";
import { failedInit, followUpDraft, newDraft, replyDraft } from "./compose";
import { FOLLOW_UP_ID, followUpOf, isDue, newlyDue } from "./follow-up";
import { addSearch, inScope, loadSearches, removeSearch, renameSearch, restoreSearch, saveSearches, searchOfEntry, SEARCH_PREFIX, useSavedSearches, type SavedSearch } from "./saved-searches";
import { SaveSearchDialog } from "./components/SavedSearch";
import { FollowUpDialog, FollowUpList, FollowUpPanel } from "./components/FollowUp";
import { withViews } from "./body-views";
import { onWindowEvent, openComposeWindow, openDraftWindow, openMessageWindow, openPreviewWindow, type FailedSend, type WindowEvent } from "./windows";
import { isUnified, members, mergeLists, unifiedFolder, unifiedId } from "./unified";
import { ACTIVITY_EVENTS, waitForIdle } from "./activity";
import { applySync, knownRevisions, type KnownList } from "./lists";
import { ActionBar } from "./components/ActionBar";
import { StatusBar } from "./components/StatusBar";
import { focusNextZone, isZoneKey } from "./zones";
import { useThemeMode } from "./theme";
import { locale, t } from "./i18n";
import { FolderPane, SCHEDULED_ID } from "./components/FolderPane";
import { ScheduledList } from "./components/ScheduledList";
import { longDate } from "./format";
import { MessageList, type FilterMode, type SortMode } from "./components/MessageList";
import { NavRail } from "./components/NavRail";
import { ReadingPane } from "./components/ReadingPane";
import { pickById, whenAccepted, withFlag, withKeyword } from "./selection";
import { useUpdateCheck } from "./updates";
import { UpdateDialog } from "./components/UpdateDialog";
import { AgendaColumn } from "./components/AgendaColumn";
import { loadAgendaShown, saveAgendaShown } from "./agenda";
import { PIM_CHANGED } from "./api";
import { CommandPalette } from "./components/CommandPalette";
import { ShortcutsDialog } from "./components/ShortcutsDialog";
import { shortcutCommands, type PaletteCommand } from "./palette";
import { isHelpKey, shortcutFor, type ShortcutId } from "./shortcuts";
import type {
  Account,
  MailChanged,
  AttachmentInfo,
  Folder,
  FolderListing,
  FolderRole,
  Message,
  MessageSummary,
  FolderConversations,
  MoveReport,
  ScheduledItem,
  FollowUp,
  SendReport,
  SearchCursor,
} from "./types";
import { LibrixSpinner } from "./components/LibrixSpinner";
import { defaultPaneWidths, rootFontSize } from "./text-scale";
import { ConversationStrip } from "./components/ConversationStrip";
import type { ContactPrefill } from "./components/ContactsView";

/** Erreur due à l'absence de réseau (et non à un compte mal configuré) ? */
/** Résultats ajoutés à ceux déjà affichés, sans doublon (les nouveaux l'emportent), plus récents d'abord (lot VT3). */
function mergeResults(shown: MessageSummary[], added: MessageSummary[]): MessageSummary[] {
  const ids = new Set(added.map((m) => m.id));
  return [...added, ...shown.filter((m) => !ids.has(m.id))].sort((a, b) => b.date - a.date);
}

function isNetworkError(message: string): boolean {
  return /» introuvable|” not found|” no encontrado|connexion à .* impossible|could not connect|no se puede conectar|connexion fermée|connection closed|conexión cerrada|unreachable|timed out|délai|network|error de red|résolution|failed to lookup|erreur réseau/i.test(
    message,
  );
}

/** État du réseau signalé par le système (NetworkManager). */
function useBrowserOnline(): boolean {
  const [online, setOnline] = useState(() => navigator.onLine);
  useEffect(() => {
    const on = () => setOnline(true);
    const off = () => setOnline(false);
    window.addEventListener("online", on);
    window.addEventListener("offline", off);
    return () => {
      window.removeEventListener("online", on);
      window.removeEventListener("offline", off);
    };
  }, []);
  return online;
}

/** Garde l'ancienne liste (même référence) si rien n'a changé : React ne redessine rien. */
function sameList(old: MessageSummary[], next: MessageSummary[]): MessageSummary[] {
  if (old.length !== next.length) return next;
  for (let i = 0; i < old.length; i++) {
    const a = old[i];
    const b = next[i];
    if (
      a.id !== b.id ||
      a.date !== b.date ||
      a.subject !== b.subject ||
      a.preview !== b.preview ||
      a.fromName !== b.fromName ||
      a.fromEmail !== b.fromEmail ||
      a.folderId !== b.folderId ||
      a.hasAttachments !== b.hasAttachments ||
      a.flags.seen !== b.flags.seen ||
      a.flags.flagged !== b.flags.flagged ||
      a.flags.answered !== b.flags.answered
    ) {
      return next;
    }
  }
  return old;
}

// Chargés à leur première ouverture (lot E6) : le démarrage n'attend ni
// l'agenda, ni les contacts, ni les paramètres.
const CalendarView = lazy(() => import("./components/CalendarView").then((m) => ({ default: m.CalendarView })));
const ContactsView = lazy(() => import("./components/ContactsView").then((m) => ({ default: m.ContactsView })));
const SettingsDialog = lazy(() => import("./components/SettingsDialog").then((m) => ({ default: m.SettingsDialog })));

/** Plafond d'un fichier importé, le même que `MAX_IMPORT` du backend. */
const MAX_IMPORT_BYTES = 200 * 1024 * 1024;

/** Pendant le chargement d'une vue : un indicateur discret au milieu. */
function Loading() {
  return (
    <div className="view-loading">
      <LibrixSpinner size={28} aria-label={t("Chargement")} />
    </div>
  );
}

export default function App() {
  const theme = useThemeMode();
  return (
    <FluentProvider theme={theme.theme} className={theme.className}>
      <Shell theme={theme} />
    </FluentProvider>
  );
}

/** « Envoi dans 10 s », décompté chaque seconde (lot W1). */
/**
 * Avis d'un envoi retenu (lot W1) : décompte calé sur l'heure d'envoi réelle
 * (`until`, ms Unix), recalculé à chaque tour plutôt que décompté : un
 * affichage en retard ne laisse jamais croire qu'il reste du temps (essai de
 * BE1 du 14 décembre 2026). « Annuler » disparaît une seconde avant l'heure,
 * pour que le clic arrive avant le départ.
 */
function HeldSendTitle({ until, onCancel }: { until: number; onCancel: () => void }) {
  const remaining = () => Math.max(0, until - Date.now());
  const [left, setLeft] = useState(remaining);
  useEffect(() => {
    const timer = window.setInterval(() => setLeft(remaining()), 250);
    return () => window.clearInterval(timer);
    // `until` ne change pas pendant la vie de l'avis.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const cancellable = left > CANCEL_MARGIN_MS;
  return (
    <ToastTitle action={cancellable ? <Link onClick={onCancel}>{t("Annuler@@action")}</Link> : undefined}>
      {left > 0 ? t("Envoi dans {n} s", { n: Math.ceil(left / 1000) }) : t("Envoi en cours…")}
    </ToastTitle>
  );
}

/** Marge avant l'heure d'envoi au-delà de laquelle « Annuler » n'est plus proposé. */
const CANCEL_MARGIN_MS = 1000;

function Shell({ theme }: { theme: ReturnType<typeof useThemeMode> }) {
  const toasterId = useId("toaster");
  const { dispatchToast, dismissToast } = useToastController(toasterId);

  const [accounts, setAccounts] = useState<Account[]>([]);
  /** Comptes connus, lus par les fonctions mémorisées (noms dans les messages d'erreur). */
  const accountsRef = useRef<Account[]>([]);
  accountsRef.current = accounts;
  const [folders, setFolders] = useState<Folder[]>([]);
  const [folderId, setFolderId] = useState<string | null>(null);
  /** Messages programmés (lot W2), et « À envoyer » affiché à la place de la liste. */
  const [scheduled, setScheduled] = useState<ScheduledItem[]>([]);
  const [showScheduled, setShowScheduled] = useState(false);
  /** Relances (lot RL), et « À relancer » affiché à la place de la liste. */
  const [followUps, setFollowUps] = useState<FollowUp[]>([]);
  const [showFollowUps, setShowFollowUps] = useState(false);
  /** Relances déjà annoncées dans cette session. */
  const announcedFollowUps = useRef(new Set<string>());
  const [messages, setMessages] = useState<MessageSummary[]>([]);
  /**
   * Messages retirés de la liste dès la demande de déplacement ou de
   * suppression, avant la réponse du serveur (lot J11a) : ils reviennent
   * seulement si le serveur refuse.
   */
  const [hiding, setHiding] = useState<ReadonlySet<number>>(() => new Set());
  const [syncingList, setSyncingList] = useState(false);
  const [selectedIds, setSelectedIds] = useState<number[]>([]);
  const [current, setCurrent] = useState<Message | null>(null);
  /** Message à sélectionner quand le dossier demandé s'affiche (clic sur une notification, lot IF7b). */
  const openOnArrival = useRef<number | null>(null);
  const [loadingMessage, setLoadingMessage] = useState(false);
  const [search, setSearch] = useState("");
  /** Recherche dans tous les dossiers : résultats affichés à la place du dossier. */
  const [searchResults, setSearchResults] = useState<MessageSummary[] | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [searching, setSearching] = useState(false);
  /** Suite de la recherche dans le cache (lot VT3) : demandée au bout de la liste. */
  const [searchNext, setSearchNext] = useState<SearchCursor | null>(null);
  /** Messages sans leur contenu sur cet ordinateur, dits avec les résultats (lot VT3). */
  const [searchWithoutBody, setSearchWithoutBody] = useState(0);
  /** Recherche envoyée et boîtes visées, pour demander la suite (lot VT3). */
  const searchScope = useRef<{ sent: string; accountId: string | null } | null>(null);
  const loadingMoreResults = useRef(false);
  /** Recherches enregistrées (lot DR), et celle qui est affichée. */
  const savedSearches = useSavedSearches();
  const [activeSearch, setActiveSearch] = useState<string | null>(null);
  const searchSeq = useRef(0);
  /** Recherche lancée automatiquement après une pause dans la saisie. */
  const searchTimer = useRef<number | undefined>(undefined);
  /** Messages concernés par des actions faites hors connexion, en attente du réseau. */
  const [pendingActions, setPendingActions] = useState(0);
  /** Modifie la liste affichée, dossier et résultats de recherche. */
  /** Dernière liste reçue de chaque dossier, avec sa version dans le cache (audit P1). */
  const knownLists = useRef(new Map<string, KnownList>());
  /** Dossier dont la liste est à l'écran. */
  const shownList = useRef<string | null>(null);
  /** « Tout synchroniser » : la prochaine relecture de la liste affichée est complète (lot VS4). */
  const fullSyncNext = useRef(false);
  const patchList = useCallback((fn: (list: MessageSummary[]) => MessageSummary[]) => {
    setMessages(fn);
    setSearchResults((list) => (list ? fn(list) : list));
  }, []);
  const [sort, setSort] = useState<SortMode>("date-desc");
  const [filter, setFilter] = useState<FilterMode>("all");
  const [draggingIds, setDraggingIds] = useState<number[]>([]);
  const [accountErrors, setAccountErrors] = useState<Record<string, string>>({});
  /** Aucun serveur joignable pour raison réseau : mode hors ligne. */
  const [networkDown, setNetworkDown] = useState(false);
  const browserOnline = useBrowserOnline();
  const offline = !browserOnline || networkDown;
  const offlineRef = useRef(offline);
  offlineRef.current = offline;

  /** Erreurs par compte ; si tous les comptes échouent faute de réseau, on passe hors ligne. */
  const applyErrors = useCallback((errors: { accountId: string; message: string }[], accountCount: number) => {
    setAccountErrors(Object.fromEntries(errors.map((e) => [e.accountId, e.message])));
    setNetworkDown(
      errors.length > 0 && errors.length >= accountCount && errors.every((e) => isNetworkError(e.message)),
    );
  }, []);
  const [foldersLoading, setFoldersLoading] = useState(true);
  const [settingsOpen, setSettingsOpen] = useState(false);
  /** Paramètres déjà ouverts une fois : la fenêtre reste montée ensuite, comme avant le lot E6. */
  const [settingsLoaded, setSettingsLoaded] = useState(false);
  useEffect(() => {
    if (settingsOpen) setSettingsLoaded(true);
  }, [settingsOpen]);
  const anchorId = useRef<number | null>(null);
  /** Dossier affiché : les réponses arrivées pour un autre dossier sont ignorées. */
  const folderRef = useRef<string | null>(null);
  /** Vue des dossiers : unifiée (par défaut) ou comptes séparés ; retenue d'un lancement à l'autre. */
  const [unifiedView, setUnifiedView] = useState<boolean>(() => {
    try {
      return localStorage.getItem("librix.unifiedView") !== "0";
    } catch {
      return true;
    }
  });
  const unifiedViewRef = useRef(unifiedView);
  unifiedViewRef.current = unifiedView;
  /** Dossiers connus, lus par les fonctions mémorisées (dossiers unifiés). */
  const foldersRef = useRef<Folder[]>([]);
  foldersRef.current = folders;

  const notify = useCallback(
    (title: string, body?: string, intent: "success" | "error" | "info" = "success") => {
      // Toute erreur montrée est aussi notée au journal (0.8.1).
      if (intent === "error") logShownError(title, body);
      dispatchToast(
        <Toast>
          <ToastTitle>{title}</ToastTitle>
          {body && <ToastBody>{body}</ToastBody>}
        </Toast>,
        // Erreurs affichées plus longtemps : elles demandent souvent une action.
        { intent, timeout: intent === "error" ? 8000 : 6000 },
      );
    },
    [dispatchToast],
  );

  const fail = useCallback((e: unknown) => notify(t("Erreur"), String(e), "error"), [notify]);

  /**
   * Avis à place fixe (lot RC2) : le nouveau remplace le précédent de même
   * place au lieu de s'empiler (déplacements et suppressions à la suite).
   * Fluent garde un avis fermé le temps de son animation de sortie et ignore
   * un nouvel avis du même identifiant : chaque avis a donc le sien, et la
   * place retient le dernier pour le fermer.
   */
  const toastSlots = useRef(new Map<string, string>());
  const toastSeq = useRef(0);
  const dispatchInSlot = useCallback(
    (slot: string, content: ReactNode, options: { intent: "success" | "error" | "info"; timeout: number }) => {
      const previous = toastSlots.current.get(slot);
      if (previous) dismissToast(previous);
      toastSeq.current += 1;
      const toastId = `${slot}-${toastSeq.current}`;
      toastSlots.current.set(slot, toastId);
      dispatchToast(content, { ...options, toastId });
    },
    [dispatchToast, dismissToast],
  );
  const dismissSlot = useCallback(
    (slot: string) => {
      const previous = toastSlots.current.get(slot);
      if (previous) dismissToast(previous);
    },
    [dismissToast],
  );
  const replaceToast = useCallback(
    (id: string, title: string, body: string, intent: "success" | "error" | "info") => {
      if (intent === "error") logShownError(title, body);
      dispatchInSlot(
        id,
        <Toast>
          <ToastTitle>{title}</ToastTitle>
          {body && <ToastBody>{body}</ToastBody>}
        </Toast>,
        { intent, timeout: intent === "error" ? 8000 : 6000 },
      );
    },
    [dispatchInSlot],
  );

  /** Dernier déplacement réussi, cumulé par destination, montré dans la barre d'état (lot RC2). */
  const [moveNote, setMoveNote] = useState<{ where: string; n: number; at: number } | null>(null);
  useEffect(() => {
    if (!moveNote) return;
    const timer = window.setTimeout(() => setMoveNote(null), 8000);
    return () => window.clearTimeout(timer);
  }, [moveNote]);

  // Trousseau du système indisponible : le cache local est en clair sur le
  // disque. Dit une fois au démarrage, pas seulement dans le journal (audit 0.5.0).
  useEffect(() => {
    api
      .portableStatus()
      .then((st) => {
        if (st.plainCache) {
          notify(
            t("Cache local non chiffré"),
            t("Le trousseau du système ne répond pas : les messages gardés sur cet ordinateur ne sont pas chiffrés. Vérifiez le trousseau, puis relancez Librix Mail."),
            "error",
          );
        }
      })
      .catch(() => {});
  }, [notify]);

  /** Fenêtre de saisie ou de confirmation en cours (dossiers). */
  const [dialog, setDialog] = useState<JSX.Element | null>(null);
  /** Fenêtre d'aide des raccourcis clavier (lot V). */
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);

  // Le menu du moteur web (Précédent, Recharger, Inspecter…) n'a rien à faire ici ;
  // il reste dans les champs de saisie pour copier-coller.
  useEffect(() => {
    const block = (e: MouseEvent) => {
      const target = e.target as HTMLElement | null;
      if (target?.closest("input, textarea, [contenteditable='true']")) return;
      e.preventDefault();
    };
    window.addEventListener("contextmenu", block);
    return () => window.removeEventListener("contextmenu", block);
  }, []);

  // ---------------------------------------------------------- largeur des colonnes

  const [widths, setWidths] = useState<{ folder: number; list: number }>(() => {
    try {
      const saved = JSON.parse(localStorage.getItem("librix.paneWidths") ?? "null");
      if (saved && typeof saved.folder === "number" && typeof saved.list === "number") return saved;
    } catch {
      // valeurs par défaut
    }
    return defaultPaneWidths(rootFontSize(), window.innerWidth);
  });

  useEffect(() => {
    try {
      localStorage.setItem("librix.paneWidths", JSON.stringify(widths));
    } catch {
      // stockage indisponible : la largeur vaut pour cette session
    }
  }, [widths]);

  // Disposition (Paramètres › Général) : volet de lecture à droite, en bas ou masqué.
  const generalSettings = useGeneral();
  const { layout, keepInTray } = generalSettings;

  // Zone de notification (lot B3) : réglage transmis au backend, qui cache la
  // fenêtre au lieu de la fermer ; « Nouveau message » depuis le menu de l'icône.
  useEffect(() => {
    api.setKeepInTray(keepInTray).catch(() => {
      // backend indisponible (aperçu navigateur) : sans objet
    });
  }, [keepInTray]);
  const [listHeight, setListHeight] = useState<number>(() => {
    try {
      const h = Number(localStorage.getItem("librix.listHeight"));
      if (h >= 120) return h;
    } catch {
      // valeur par défaut
    }
    return 320;
  });

  useEffect(() => {
    try {
      localStorage.setItem("librix.listHeight", String(listHeight));
    } catch {
      // stockage indisponible : la hauteur vaut pour cette session
    }
  }, [listHeight]);

  /** Glisser une séparation pour régler la largeur d'une colonne (ou la hauteur de la liste). */
  const startResize = (which: "folder" | "list" | "height") => (e: ReactMouseEvent) => {
    e.preventDefault();
    const vertical = which === "height";
    const origin = vertical ? e.clientY : e.clientX;
    const start = vertical ? listHeight : widths[which];
    const [min, max] = which === "folder" ? [160, 480] : which === "list" ? [260, 900] : [120, window.innerHeight - 200];
    const move = (ev: MouseEvent) => {
      const v = Math.round(Math.min(max, Math.max(min, start + (vertical ? ev.clientY : ev.clientX) - origin)));
      if (vertical) setListHeight(v);
      else setWidths((cur) => ({ ...cur, [which]: v }));
    };
    const up = () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      document.body.classList.remove("resizing", "resizing-rows");
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
    document.body.classList.add("resizing");
    if (vertical) document.body.classList.add("resizing-rows");
  };

  /** Arborescence depuis le cache local : immédiat. */
  const loadCachedFolders = useCallback(async () => {
    try {
      const listing = await api.listFolders();
      setFolders(listing.folders);
      return listing.folders;
    } catch (e) {
      fail(e);
      return [];
    }
  }, [fail]);

  /** Synchronisation de l'arborescence avec les serveurs (réseau). */
  const reloadFolders = useCallback(async () => {
    setFoldersLoading(true);
    try {
      const listing = await api.syncFolders();
      setFolders(listing.folders);
      applyErrors(listing.errors, new Set(listing.folders.map((f) => f.accountId)).size);
      return listing.folders;
    } catch (e) {
      fail(e);
      return [];
    } finally {
      setFoldersLoading(false);
    }
  }, [fail]);

  // Bouton « Actualiser les dossiers » (lot P) : un clic pendant une relecture
  // en programme une autre, lancée dès la fin de celle-ci.
  const foldersAgain = useRef(false);
  const refreshFolders = useCallback(() => {
    if (foldersLoading) {
      foldersAgain.current = true;
      return;
    }
    void reloadFolders();
  }, [foldersLoading, reloadFolders]);
  useEffect(() => {
    if (foldersLoading || !foldersAgain.current) return;
    foldersAgain.current = false;
    void reloadFolders();
  }, [foldersLoading, reloadFolders]);

  /**
   * Liste d'un dossier : d'abord le cache (immédiat), puis la synchronisation.
   * Un dossier unifié réunit les listes de ses dossiers membres, triées par date.
   */
  const syncList = useCallback(
    async (id: string) => {
      const sources = isUnified(id) ? members(id, foldersRef.current).map((f) => f.id) : [id];
      const known = knownLists.current;
      // Dossier déjà affiché (cycle de synchronisation, IDLE, après une action) :
      // la liste à l'écran est à jour, inutile de relire tout le cache (audit P1).
      const shown = shownList.current === id && sources.every((s) => known.has(s));
      shownList.current = id;
      // Lot VS4 : dossier déjà affiché (cycle, IDLE, après une action) : relu
      // seulement s'il a changé ; ouverture ou « Tout synchroniser » : tout relu.
      const depth = shown && !fullSyncNext.current ? "ifChanged" : "full";
      fullSyncNext.current = false;
      if (!shown) {
        try {
          const cached = await Promise.all(sources.map((s) => api.listMessages(s)));
          if (folderRef.current === id) setMessages((old) => sameList(old, mergeLists(cached)));
        } catch (e) {
          fail(e);
        }
      }
      setSyncingList(true);
      try {
        // Un seul appel : les comptes se synchronisent en parallèle côté application,
        // et une liste inchangée depuis la dernière fois n'est pas renvoyée (audit P1).
        let results: { messages: MessageSummary[] | null; error: string | null }[];
        try {
          const synced = await api.syncChangedLists(sources, knownRevisions(known, sources), depth);
          // Règles lancées juste après : ces dossiers ne sont pas resynchronisés (lot RC2).
          noteSynced(synced.filter((r) => !r.error).map((r) => r.folderId));
          const { changed, lists } = applySync(known, synced);
          results = synced.map((r, i) => ({ messages: changed ? (lists[i] ?? []) : null, error: r.error }));
        } catch (e) {
          results = await Promise.all(
            sources.map(async (s) => ({ messages: await api.listMessages(s).catch(() => []), error: String(e) })),
          );
        }
        if (folderRef.current !== id) return;
        // Liste inchangée : pas de nouveau rendu.
        if (results.some((r) => r.messages !== null)) {
          setMessages((old) => sameList(old, mergeLists(results.map((r) => r.messages ?? []))));
        }
        // Connexions à refaire : déjà signalées par le bandeau « Reconnecter », pas de doublon ici.
        // Seulement celles du courrier : un agenda à reconnecter ne masque pas les erreurs du courrier (A3).
        const pending = new Set(
          (await api.authPending().catch(() => [])).filter((p) => p.scope !== "pim").map((p) => p.user.toLowerCase()),
        );
        const errors = results.flatMap((r, i) => {
          if (!r.error) return [];
          const f = foldersRef.current.find((x) => x.id === sources[i]);
          const account = accountsRef.current.find((a) => a.id === f?.accountId);
          if (account && pending.has(account.email.trim().toLowerCase())) return [];
          const name = account?.name ?? f?.accountId ?? sources[i];
          return [sources.length > 1 ? t("{account} : {error}", { account: name, error: r.error }) : r.error];
        });
        // Hors ligne : la liste en cache suffit, pas d'alerte à chaque cycle.
        if (errors.length > 0 && !offlineRef.current && !errors.every(isNetworkError)) {
          notify(t("Synchronisation impossible"), errors.join("\n"), "error");
        }
      } finally {
        if (folderRef.current === id) setSyncingList(false);
      }
    },
    [fail, notify],
  );

  /**
   * Synchronisation de la liste, une seule à la fois par dossier (lot RC2) :
   * une demande pendant qu'elle tourne est notée et refaite une fois après.
   * Dix suppressions à la suite empilaient dix synchronisations de la même
   * boîte sur la même connexion (jusqu'à 17 secondes d'attente).
   */
  const listInFlight = useRef<{ id: string; again: boolean } | null>(null);
  const reloadMessagesRef = useRef<(id: string) => Promise<void>>(async () => {});
  const reloadMessages = useCallback(
    async (id: string) => {
      const running = listInFlight.current;
      if (running?.id === id) {
        running.again = true;
        return;
      }
      listInFlight.current = { id, again: false };
      try {
        await syncList(id);
      } finally {
        const again = listInFlight.current?.id === id && listInFlight.current.again;
        if (listInFlight.current?.id === id) listInFlight.current = null;
        if (again) void reloadMessagesRef.current(id);
      }
    },
    [syncList],
  );
  reloadMessagesRef.current = reloadMessages;

  /**
   * Liste d'un dossier relue dans le cache seul (lot RC2) : après un
   * déplacement ou une suppression, le cache est déjà à jour, inutile
   * d'interroger le serveur.
   */
  const reloadFromCache = useCallback(
    async (id: string) => {
      const sources = isUnified(id) ? members(id, foldersRef.current).map((f) => f.id) : [id];
      try {
        const cached = await Promise.all(sources.map((s) => api.listMessages(s)));
        if (folderRef.current === id) setMessages((old) => sameList(old, mergeLists(cached)));
      } catch (e) {
        fail(e);
      }
    },
    [fail],
  );

  /**
   * Garde le dossier courant s'il existe encore. Sinon : la boîte de réception
   * unifiée s'il y a plusieurs comptes, la boîte de réception du compte sinon.
   */
  const pickFolder = useCallback((f: Folder[]) => {
    setFolderId((current) => {
      const keep = isUnified(current)
        ? unifiedViewRef.current && members(current, f).length > 0
        : !!current && f.some((x) => x.id === current);
      if (keep) return current;
      const inboxes = f.filter((x) => x.role === "inbox");
      if (unifiedViewRef.current && new Set(inboxes.map((x) => x.accountId)).size > 1) return unifiedId("inbox");
      return inboxes[0]?.id ?? f[0]?.id ?? null;
    });
  }, []);

  // Chargement initial : tout depuis le cache, puis synchronisation en arrière-plan.
  const reloadAll = useCallback(async () => {
    try {
      setAccounts(await api.listAccounts());
    } catch (e) {
      fail(e);
    }
    pickFolder(await loadCachedFolders());
    pickFolder(await reloadFolders());
  }, [fail, loadCachedFolders, reloadFolders, pickFolder]);

  useEffect(() => {
    void reloadAll();
  }, [reloadAll]);

  useEffect(() => {
    folderRef.current = folderId;
    searchSeq.current++;
    setActiveSearch(null);
    setSearchResults(null);
    setSearchNext(null);
    setSearchQuery("");
    setSearching(false);
    // Message à ouvrir à l'arrivée dans le dossier (clic sur une notification, lot IF7b).
    const opening = openOnArrival.current;
    openOnArrival.current = null;
    setSelectedIds(opening === null ? [] : [opening]);
    setCurrent(null);
    setMessages([]);
    setSyncingList(false);
    if (folderId) void reloadMessages(folderId);
  }, [folderId, reloadMessages]);

  // ---------------------------------------------------------- hors connexion

  /** Dernière action de l'utilisateur dans la fenêtre (lot VS3). */
  const lastActivity = useRef(Date.now());
  useEffect(() => {
    const mark = () => {
      lastActivity.current = Date.now();
    };
    for (const name of ACTIVITY_EVENTS) window.addEventListener(name, mark, { capture: true, passive: true });
    return () => {
      for (const name of ACTIVITY_EVENTS) window.removeEventListener(name, mark, { capture: true });
    };
  }, []);

  /** Messages restant à télécharger pour la lecture hors connexion (null : inconnu). */
  const [offlinePending, setOfflinePending] = useState<number | null>(null);
  const prefetching = useRef(false);

  /**
   * Télécharge en arrière-plan le contenu des messages (sauf corbeille et
   * indésirables), par petites étapes pour laisser la main à l'interface.
   * `resync` : resynchroniser aussi chaque dossier et compléter les plus anciens.
   */
  /**
   * Rejoue les actions faites hors connexion et reprend les déplacements
   * interrompus ; renvoie le nombre d'opérations menées à bien.
   */
  const flushPending = useCallback(async () => {
    try {
      const report = await api.flushPending();
      setPendingActions(report.remaining);
      return report.done;
    } catch {
      return 0;
    }
  }, []);

  const runPrefetch = useCallback(async (resync: boolean) => {
    if (prefetching.current) return;
    prefetching.current = true;
    try {
      for (;;) {
        // Lot VS3 : chaque étape attend 10 s sans clavier ni souris (ou la
        // fenêtre cachée) ; une action de l'utilisateur suspend le passage
        // entre deux étapes, le temps qu'il finisse.
        await waitForIdle(
          () => lastActivity.current,
          () => document.hidden || !document.hasFocus(),
        );
        const report = await api.prefetchStep(resync);
        setOfflinePending(report.remaining);
        if (report.done) break;
        await new Promise((r) => setTimeout(r, report.fetched > 0 ? 150 : 50));
      }
    } catch {
      // Hors ligne ou serveur indisponible : nouvelle tentative au prochain cycle.
    } finally {
      prefetching.current = false;
    }
  }, []);

  // Retour du réseau signalé par le système : on resynchronise tout de suite.
  useEffect(() => {
    const back = async () => {
      await flushPending();
      void reloadFolders();
      if (folderRef.current) void reloadMessages(folderRef.current);
      void runPrefetch(false);
    };
    // Messages en attente d'un nouvel essai (lot BE2) : ils partent sans attendre leur heure.
    const resend = () => void api.retrySendsNow().catch(() => {});
    window.addEventListener("online", back);
    window.addEventListener("online", resend);
    return () => {
      window.removeEventListener("online", back);
      window.removeEventListener("online", resend);
    };
  }, [flushPending, reloadFolders, reloadMessages, runPrefetch]);

  /**
   * Tri automatique des indésirables (lot SP3), sur les nouveaux messages que
   * les règles ont laissés dans les boîtes : seulement quand le filtre a assez
   * appris. La première fois, le tri est activé d'office, avec un avis
   * (décision de Fabrice, 17 décembre 2026). Rend les messages classés.
   */
  const sortJunk = async (kept: MessageSummary[]): Promise<Set<number>> => {
    const settings = loadSettings();
    if (kept.length === 0 || settings.junkAuto === false) return new Set();
    const status = await api.junkStatus().catch(() => null);
    if (!status?.ready) return new Set();
    if (settings.junkAuto === null) {
      saveSettings({ ...settings, junkAuto: true });
      notify(
        t("Librix Mail trie maintenant les indésirables"),
        t("Il a assez appris de vos signalements. Pour le couper ou régler sa sensibilité : Paramètres › Courrier › Courrier indésirable."),
        "info",
      );
    }
    const result = await api.junkSort(kept.map((m) => m.id), settings.junkSensitivity, settings.junkExcluded).catch(() => null);
    if (!result || result.classified.length === 0) return new Set();
    void reloadFolders();
    if (folderRef.current) void reloadMessages(folderRef.current);
    return new Set(result.classified);
  };

  /** Règles de classement sur les nouveaux messages des boîtes de réception. */
  // `announce` : notifier les nouveaux messages restés dans les boîtes (lot B4) ;
  // pas au premier passage, qui découvre ce qui est arrivé pendant la fermeture.
  const runRulesRef = useRef<(announce?: boolean) => Promise<void>>(async () => {});
  runRulesRef.current = async (announce = true) => {
    const report = await runInboxRules(foldersRef.current);
    if (!report) return;
    // Après les règles, le tri des indésirables (lot SP3) : les messages classés
    // ne sont ni annoncés ni répondus.
    const junk = await sortJunk(report.kept);
    if (junk.size > 0) {
      report.kept = report.kept.filter((m) => !junk.has(m.id));
      report.arrivals = report.arrivals.filter((m) => !junk.has(m.id));
    }
    if (announce) announceArrivals(report.arrivals, accountsRef.current);
    // Messages annoncés lus ailleurs ou partis de la boîte : notification retirée (lot IF7b).
    void settleAnnounced();
    // Absence répondue par Librix Mail (lot AC) : le backend ne répond qu'aux
    // comptes concernés, une fois par expéditeur.
    if (report.kept.length > 0) {
      api.absenceAnswer(report.kept.map((m) => m.id)).catch(() => {
        // réponse d'absence impossible : notée dans le journal de diagnostic
      });
    }
    if (report.matched > 0) {
      void reloadFolders();
      if (folderRef.current) void reloadMessages(folderRef.current);
    }
    const failures = report.failed.filter((f) => !isNetworkError(f));
    if (failures.length > 0) notify(t("Règles : classement incomplet"), failures.slice(0, 3).join("\n"), "error");
  };

  // « Me le rappeler plus tard » (lot PT) : dossier « Plus tard » de chaque
  // compte, heure du retour dans un mot-clé caché du message.
  const laterDeps: LaterDeps = {
    folders: () => foldersRef.current,
    list: (id) => api.listMessages(id),
    move: (ids, target) => api.moveMessages(ids, target),
    setLabel: (ids, key, on) => api.setLabel(ids, key, on),
    setSeen: (ids, seen) => api.setSeen(ids, seen),
    createFolder: async (accountId, name) => {
      const listing = await api.createFolder(accountId, null, name);
      setFolders(listing.folders);
      foldersRef.current = listing.folders;
      return listing.folders.find((f) => f.accountId === accountId && f.parentId === null && f.name === name);
    },
    exempt: exemptFromRules,
  };
  const laterDepsRef = useRef(laterDeps);
  laterDepsRef.current = laterDeps;

  // Retours à l'heure dite : vérifiés chaque minute dans le cache, et le dossier
  // relu sur le serveur toutes les dix minutes (message mis de côté ailleurs).
  useEffect(() => {
    let tick = 0;
    const check = async () => {
      const deps = laterDepsRef.current;
      const synced = tick++ % 10 === 0;
      const { returned, failed } = await returnDue(
        { ...deps, list: synced ? (id) => api.syncMessages(id) : deps.list },
        Math.floor(Date.now() / 1000),
      );
      if (returned > 0) {
        notify(
          returned > 1 ? t("{n} messages sont revenus") : t("Un message est revenu"),
          t("De retour dans la boîte de réception, non lus."),
          "info",
        );
        void reloadFolders();
        if (folderRef.current) void reloadMessages(folderRef.current);
      }
      const shown = failed.filter((f) => !isNetworkError(f));
      if (shown.length > 0) notify(t("Retour des messages mis de côté incomplet"), shown.slice(0, 3).join("\n"), "error");
    };
    const first = window.setTimeout(check, 8_000);
    const timer = window.setInterval(check, 60_000);
    return () => {
      window.clearTimeout(first);
      window.clearInterval(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // « Appliquer maintenant » (Paramètres › Règles) : listes et compteurs à jour.
  useEffect(() => {
    const refresh = () => {
      void reloadFolders();
      if (folderRef.current) void reloadMessages(folderRef.current);
    };
    window.addEventListener("librix:rules-applied", refresh);
    return () => window.removeEventListener("librix:rules-applied", refresh);
  }, [reloadFolders, reloadMessages]);

  // Premier tour complet peu après le démarrage, puis toutes les 15 minutes.
  useEffect(() => {
    const first = window.setTimeout(async () => {
      // Actions hors connexion et déplacements interrompus de la session précédente.
      await flushPending();
      await runRulesRef.current(false);
      void runPrefetch(true);
      void syncPimRef.current();
    }, 5_000);
    const full = window.setInterval(() => {
      void runPrefetch(true);
      // Contacts et agenda : relus entièrement, donc moins souvent que le courrier.
      void syncPimRef.current();
    }, 15 * 60_000);
    return () => {
      window.clearTimeout(first);
      window.clearInterval(full);
    };
  }, [flushPending, runPrefetch]);

  // Pastille sur l'icône de la barre des tâches (Windows, lot RC2) : non lus
  // des boîtes de réception de tous les comptes.
  const inboxUnread = useMemo(() => folders.reduce((n, f) => (f.role === "inbox" ? n + f.unread : n), 0), [folders]);
  useEffect(() => {
    api.setUnreadBadge(inboxUnread).catch(() => {});
  }, [inboxUnread]);

  // Actions restées en attente du réseau : nouvel essai chaque minute, sans
  // attendre la synchronisation suivante (lot RC2 : sinon elles attendaient
  // jusqu'à quinze minutes, et les messages concernés semblaient revenus).
  useEffect(() => {
    if (pendingActions === 0) return;
    const timer = window.setInterval(async () => {
      const done = await flushPending();
      if (done > 0) {
        void reloadFolders();
        if (folderRef.current) void reloadMessages(folderRef.current);
      }
    }, 60_000);
    return () => window.clearInterval(timer);
  }, [pendingActions, flushPending, reloadFolders, reloadMessages]);

  // Synchronisation automatique (fréquence réglée dans Paramètres › Courrier), puis contenu des nouveaux messages.
  const mailSettings = useMailSettings();
  const { syncMinutes } = mailSettings;
  /** Étiquettes définies (lot ET), dans l'ordre des Paramètres. */
  const labelViews = useMemo(() => loadLabels(mailSettings), [mailSettings]);
  useEffect(() => {
    const timer = window.setInterval(async () => {
      await flushPending();
      // Lot VS6 : la liste affichée d'abord, puis les règles, puis l'arborescence
      // et ses compteurs. Relue en premier, l'arborescence (un STATUS par dossier,
      // 2 s chez Netcourrier) faisait attendre la liste sur la même connexion.
      if (folderRef.current) await reloadMessages(folderRef.current);
      await runRulesRef.current();
      void reloadFolders();
      void runPrefetch(false);
    }, Math.max(1, syncMinutes) * 60_000);
    return () => window.clearInterval(timer);
  }, [flushPending, reloadFolders, reloadMessages, runPrefetch, syncMinutes]);

  // Ouvre le message quand un seul est sélectionné, et le marque comme lu.
  const single = selectedIds.length === 1 ? selectedIds[0] : null;
  /** Message de la conversation ouvert dans le volet à la place de celui sélectionné (lot U3). */
  const [pickedInThread, setPickedInThread] = useState<number | null>(null);
  useEffect(() => setPickedInThread(null), [single]);
  const shownId = single === null ? null : (pickedInThread ?? single);
  useEffect(() => {
    if (shownId === null) {
      setCurrent(null);
      setLoadingMessage(false);
      return;
    }
    let cancelled = false;
    setLoadingMessage(true);
    api
      .getMessage(shownId)
      .then(async (m) => {
        if (cancelled) return;
        setCurrent(m);
        // Message ouvert : s'il venait d'être annoncé, sa notification n'a plus d'objet (lot IF7b).
        announcedSeen([m.id]);
        // Aperçu recalculé sur le message entier (le backend met aussi son cache à jour).
        patchList((list) => list.map((x) => (x.id === m.id && x.preview !== m.preview ? { ...x, preview: m.preview } : x)));
        if (!m.flags.seen) {
          // Affichage mis à jour tout de suite ; le serveur suit en arrière-plan.
          patchList((list) => list.map((x) => (x.id === m.id ? { ...x, flags: { ...x.flags, seen: true } } : x)));
          setFolders((fs) => fs.map((f) => (f.id === m.folderId ? { ...f, unread: Math.max(0, f.unread - 1) } : f)));
          api.setSeen([m.id], true).then(refreshPending, fail);
        }
      })
      .catch(fail)
      .finally(() => !cancelled && setLoadingMessage(false));
    return () => {
      cancelled = true;
    };
  }, [shownId, fail]);

  /** Liste affichée : recherche, filtre puis tri. */
  const visible = useMemo(() => {
    const q = search.trim().toLowerCase();
    // Résultats de recherche : déjà filtrés par les serveurs (le corps compris).
    let list = searchResults ?? (q
      ? messages.filter((m) =>
          [m.subject, m.fromName, m.fromEmail, m.preview].some((s) => s.toLowerCase().includes(q)),
        )
      : messages);
    if (hiding.size > 0) list = list.filter((m) => !hiding.has(m.id));
    if (filter === "unread") list = list.filter((m) => !m.flags.seen);
    else if (filter === "flagged") list = list.filter((m) => m.flags.flagged);
    else if (filter === "attachments") list = list.filter((m) => m.hasAttachments);
    const byText = (a: string, b: string) => a.localeCompare(b, locale(), { sensitivity: "base" });
    if (sort === "date-asc") list = [...list].sort((a, b) => a.date - b.date);
    else if (sort === "from") list = [...list].sort((a, b) => byText(a.fromName || a.fromEmail, b.fromName || b.fromEmail) || b.date - a.date);
    else if (sort === "subject") list = [...list].sort((a, b) => byText(a.subject, b.subject) || b.date - a.date);
    return list;
  }, [messages, searchResults, search, filter, sort, hiding]);

  const folderById = useMemo(() => new Map(folders.map((f) => [f.id, f])), [folders]);
  const currentFolder = isUnified(folderId) ? unifiedFolder(folderId, folders) : folderId ? folderById.get(folderId) : undefined;
  const currentAccount = accounts.find((a) => a.id === currentFolder?.accountId);
  const selectedSet = useMemo(() => new Set(selectedIds), [selectedIds]);
  const selectedMessages = useMemo(() => pickById(visible, selectedSet), [visible, selectedSet]);

  // Conversations (lot U2) : hors recherche et hors dossiers unifiés, selon le réglage.
  const threaded = folderId !== null && searchResults === null && !search.trim() && conversationsIn(generalSettings, folderId);
  // Boîte unifiée : les conversations de chacun de ses dossiers.
  // Clé stable : la liste des dossiers change (compteurs) sans que ses membres changent.
  const threadFolders = !folderId ? "" : isUnified(folderId) ? members(folderId, folders).map((f) => f.id).join("\n") : folderId;
  const [conversations, setConversations] = useState<FolderConversations | null>(null);
  const [expandedThreads, setExpandedThreads] = useState<ReadonlySet<number>>(new Set());
  useEffect(() => {
    setExpandedThreads(new Set());
  }, [folderId]);
  useEffect(() => {
    if (!threaded || !folderId) {
      setConversations(null);
      return;
    }
    let alive = true;
    Promise.all(threadFolders.split("\n").map((id) => api.folderConversations(id)))
      .then((all) => alive && setConversations(mergeConversations(all)))
      .catch(() => alive && setConversations(null));
    return () => {
      alive = false;
    };
  }, [threaded, folderId, threadFolders, messages]);
  const threads = useMemo(
    () => (threaded && conversations ? threadRows(visible, conversations, expandedThreads) : null),
    [threaded, conversations, visible, expandedThreads],
  );
  /** Lignes de la liste : les conversations, ou les messages à plat. */
  const listed = threads?.rows ?? visible;
  const toggleThread = (conversation: number) =>
    setExpandedThreads((old) => {
      const next = new Set(old);
      if (!next.delete(conversation)) next.add(conversation);
      return next;
    });
  /** Conversation du message sélectionné (lot U3) : ses messages du dossier et les envoyés, du plus ancien au plus récent. */
  const threadMessages = useMemo(() => {
    const info = single === null ? undefined : threads?.info.get(single);
    if (!info || !threads) return null;
    const own = (threads.members.get(info.conversation) ?? []).flatMap((id) => visible.filter((m) => m.id === id));
    const sent = (conversations?.sent ?? []).filter((s) => s.conversation === info.conversation).map((s) => s.message);
    return { messages: [...own, ...sent].sort((a, b) => a.date - b.date), sentIds: new Set(sent.map((m) => m.id)) };
  }, [single, threads, visible, conversations]);
  /** Messages sur lesquels agir : une conversation repliée l'est en entier (lot U2). */
  const actionIds = useMemo(() => withConversations(selectedIds, threads), [selectedIds, threads]);

  const select = (id: number, mode: "single" | "toggle" | "range") => {
    if (mode === "toggle") {
      setSelectedIds((ids) => (ids.includes(id) ? ids.filter((x) => x !== id) : [...ids, id]));
      anchorId.current = id;
    } else if (mode === "range" && anchorId.current !== null) {
      const a = listed.findIndex((m) => m.id === anchorId.current);
      const b = listed.findIndex((m) => m.id === id);
      if (a < 0 || b < 0) return setSelectedIds([id]);
      const [from, to] = a < b ? [a, b] : [b, a];
      setSelectedIds(listed.slice(from, to + 1).map((m) => m.id));
    } else {
      setSelectedIds([id]);
      anchorId.current = id;
    }
  };

  /** Retire `ids` de la liste affichée, ou les y remet (`false`). */
  const hide = (ids: number[], hidden = true) => {
    // Messages supprimés, déplacés ou mis de côté : plus rien à annoncer pour eux (lot IF7b).
    if (hidden) announcedSeen(ids);
    setHiding((old) => {
      const next = new Set(old);
      for (const id of ids) {
        if (hidden) next.add(id);
        else next.delete(id);
      }
      return next;
    });
  };

  /**
   * Déplacement ou suppression en tâche de fond (lot J11a) : les messages
   * quittent la liste tout de suite, la sélection est vidée, puis le serveur
   * travaille. Seuls ceux qu'il refuse reviennent ; l'arborescence (compteurs)
   * se met à jour après, sans retenir la liste.
   */
  const runMove = async (ids: number[], where: string, call: () => Promise<MoveReport>) => {
    hide(ids);
    setSelectedIds([]);
    setCurrent((c) => (c && ids.includes(c.id) ? null : c));
    try {
      await afterMove(await call(), where, ids);
    } catch (e) {
      replaceToast("move-error", t("Erreur"), String(e), "error");
    } finally {
      hide(ids, false);
    }
  };

  const afterMove = async (report: MoveReport, where: string, ids: number[]) => {
    const n = report.moved.length;
    const queued = report.queued ?? 0;
    if (queued > 0) {
      replaceToast(
        "move-queued",
        queued > 1
          ? t("{n} déplacements en attente", { n: queued })
          : t("{n} déplacement en attente", { n: queued }),
        t("Hors connexion : fait automatiquement au retour du réseau."),
        "info",
      );
      refreshPending();
    }
    const failedIds = new Set(report.failed.map((f) => f.id));
    const gone = new Set(ids.filter((id) => !failedIds.has(id)));
    // Partis pour de bon : retirés aussi de la liste elle-même, avant que la
    // marque « en cours » ne soit levée (pas de réapparition fugitive).
    setMessages((list) => (list.some((m) => gone.has(m.id)) ? list.filter((m) => !gone.has(m.id)) : list));
    setSearchResults((list) => (list ? list.filter((m) => !gone.has(m.id)) : list));
    // Réussite : dite dans la barre d'état, cumulée tant qu'elle s'affiche,
    // plutôt qu'un avis par suppression qui s'empilait (lot RC2).
    if (n > 0) setMoveNote((prev) => ({ where, n: prev && prev.where === where ? prev.n + n : n, at: Date.now() }));
    if (report.failed.length > 0) {
      replaceToast("move-failed", t("{n} échec(s)", { n: report.failed.length }), report.failed.map((f) => f.reason).join("\n"), "error");
    }
    if (folderId) await reloadFromCache(folderId);
    void reloadFolders();
  };

  const describeFolder = (id: string) => {
    const f = folderById.get(id);
    const a = accounts.find((x) => x.id === f?.accountId);
    return f ? t("« {folder} » ({account})", { folder: f.name, account: a?.name ?? f.accountId }) : id;
  };

  const moveTo = (targetId: string, ids: number[]) => {
    // Dossiers récents du sous-menu « Déplacer » du clic droit (lot Q).
    rememberMoveTarget(targetId);
    return runMove(ids, describeFolder(targetId), () => api.moveMessages(ids, targetId));
  };

  const moveIdsToRole = (ids: number[], role: FolderRole, label: string) => runMove(ids, label, () => api.moveToRole(ids, role));

  const moveToRole = (role: FolderRole, label: string) => moveIdsToRole(actionIds, role, label);

  // ---------------------------------------------------------- recherche dans tous les dossiers

  /** Entrée dans la recherche : d'abord le cache (immédiat), puis les serveurs. */
  const runSearch = async (raw: string, accountId: string | null = null) => {
    window.clearTimeout(searchTimer.current);
    const q = raw.trim();
    if (q.length < 2) return;
    const seq = ++searchSeq.current;
    setSearchQuery(q);
    setSearching(true);
    setSelectedIds([]);
    // Étiquettes cherchées par leur nom : remplacé par leur mot-clé (lot ET).
    const sent = labelSearch(q, labelViews);
    try {
      // Recherche enregistrée limitée à un compte (lot DR) : résultats des autres écartés.
      const first = await api.searchLocal(sent);
      if (seq !== searchSeq.current) return;
      searchScope.current = { sent, accountId };
      setSearchResults(inScope(first.results, accountId));
      setSearchNext(first.next);
      setSearchWithoutBody(first.withoutBody);
      const server = await api.searchMessages(sent);
      if (seq !== searchSeq.current) return;
      // Ajoutés aux résultats affichés : pages suivantes déjà reçues comprises.
      setSearchResults((list) => mergeResults(list ?? [], inScope(server.results, accountId)));
      // Avis seulement pour les comptes sans contenu en cache (lot VT3) : pour
      // les autres, la recherche dans le cache a déjà tout parcouru.
      if (server.unfinishedUncached > 0) {
        notify(
          t("Recherche sur les serveurs arrêtée après 30 secondes"),
          server.unfinishedUncached > 1
            ? t("{n} dossiers n'ont pas été parcourus : les résultats peuvent être incomplets.", { n: server.unfinishedUncached })
            : t("Un dossier n'a pas été parcouru : les résultats peuvent être incomplets."),
          "info",
        );
      }
      if (server.errors.length > 0) {
        const network = server.errors.every((e) => isNetworkError(e.message));
        const name = (id: string) => accounts.find((a) => a.id === id)?.name ?? id;
        notify(
          network ? t("Recherche limitée à cet ordinateur") : t("Recherche incomplète"),
          network
            ? t("Serveur injoignable : seuls les messages enregistrés ici ont été parcourus.")
            : server.errors.map((e) => t("{account} : {error}", { account: name(e.accountId), error: e.message })).join("\n"),
          "info",
        );
      }
    } catch (e) {
      fail(e);
    } finally {
      if (seq === searchSeq.current) setSearching(false);
    }
  };

  /** Page suivante de la recherche dans le cache, au bout de la liste (lot VT3). */
  const loadMoreResults = async () => {
    const scope = searchScope.current;
    if (searchNext === null || scope === null || loadingMoreResults.current) return;
    loadingMoreResults.current = true;
    const seq = searchSeq.current;
    try {
      const page = await api.searchLocal(scope.sent, searchNext);
      if (seq !== searchSeq.current) return;
      setSearchResults((list) => (list ? mergeResults(list, inScope(page.results, scope.accountId)) : list));
      setSearchNext(page.next);
    } catch (e) {
      fail(e);
    } finally {
      loadingMoreResults.current = false;
    }
  };

  const closeSearch = () => {
    searchSeq.current++;
    setActiveSearch(null);
    setSearchResults(null);
    setSearchNext(null);
    setSearchQuery("");
    setSearching(false);
    setSearch("");
    setSelectedIds([]);
  };

  // ---------------------------------------------------------- dossiers de recherche (lot DR)

  /** Ouvre une recherche enregistrée : relancée, dans les boîtes choisies. */
  const openSavedSearch = (s: SavedSearch) => {
    setShowScheduled(false);
    setShowFollowUps(false);
    setActiveSearch(s.id);
    setSearch(s.query);
    void runSearch(s.query, s.accountId);
  };

  const saveCurrentSearch = () =>
    setDialog(
      <SaveSearchDialog
        query={searchQuery}
        accounts={accounts}
        existing={savedSearches}
        onSave={(name, accountId) => {
          const list = addSearch(savedSearches, { name, query: searchQuery, accountId });
          saveSearches(list);
          const added = list[list.length - 1];
          setActiveSearch(added.id);
          // Limitée à un compte : relancée telle qu'elle sera rouverte.
          if (accountId !== null) void runSearch(searchQuery, accountId);
          notify(t("Recherche enregistrée"), name);
        }}
        onClose={() => setDialog(null)}
      />,
    );

  const renameSavedSearch = (s: SavedSearch) =>
    setDialog(
      <PromptDialog
        title={t("Renommer la recherche")}
        label={t("Nouveau nom")}
        confirm={t("Renommer")}
        initial={s.name}
        onSubmit={async (name) => saveSearches(renameSearch(savedSearches, s.id, name))}
        onClose={() => setDialog(null)}
      />,
    );

  /**
   * Supprimer une recherche enregistrée : sans confirmation (lot IF3), puisque
   * rien n'est perdu d'autre que son nom et ses critères ; l'avis propose
   * « Annuler », qui la remet à sa place.
   */
  const deleteSavedSearch = (s: SavedSearch) => {
    const index = savedSearches.findIndex((x) => x.id === s.id);
    saveSearches(removeSearch(savedSearches, s.id));
    if (activeSearch === s.id) closeSearch();
    const toastId = `search-removed-${s.id}`;
    const undo = () => {
      dismissToast(toastId);
      // Liste relue : d'autres recherches ont pu changer depuis la suppression.
      saveSearches(restoreSearch(loadSearches(), s, index));
    };
    dispatchToast(
      <Toast>
        <ToastTitle action={<Link onClick={undo}>{t("Annuler@@action")}</Link>}>{t("Recherche supprimée")}</ToastTitle>
        <ToastBody>{s.name}</ToastBody>
      </Toast>,
      { toastId, intent: "info", timeout: 8000 },
    );
  };

  // ---------------------------------------------------------- actions hors connexion

  const refreshPending = () => {
    api.pendingCount().then(setPendingActions, () => {});
  };

  // ---------------------------------------------------------- actions au survol d'un message

  // Lu / indicateur : l'affichage ne change que si le backend a accepté
  // (audit B3), comme dans la fenêtre d'un message.
  const quickSeen = async (m: MessageSummary) => {
    // Conversation repliée (lot U2) : toute lue s'il y reste un non lu, sinon toute non lue.
    const ids = withConversations([m.id], threads);
    const thread = threads?.info.get(m.id);
    const seen = thread?.head && !thread.expanded ? thread.unread > 0 : !m.flags.seen;
    const changed = visible.filter((x) => ids.includes(x.id) && x.flags.seen !== seen).length;
    await whenAccepted(
      api.setSeen(ids, seen),
      () => {
        patchList((list) => withFlag(list, ids, "seen", seen));
        if (seen) announcedSeen(ids);
        setFolders((fs) =>
          fs.map((f) => (f.id === m.folderId ? { ...f, unread: Math.max(0, f.unread + (seen ? -changed : changed)) } : f)),
        );
      },
      fail,
      refreshPending,
    );
  };

  const quickFlag = async (m: MessageSummary) => {
    const flagged = !m.flags.flagged;
    const ids = withConversations([m.id], threads);
    await whenAccepted(
      api.setFlagged(ids, flagged),
      () => {
        patchList((list) => withFlag(list, ids, "flagged", flagged));
      },
      fail,
      refreshPending,
    );
  };

  /**
   * Supprimer : les brouillons demandent confirmation (bouton de la barre,
   * poubelle au survol), les autres messages partent directement à la corbeille.
   */
  /**
   * Message à sélectionner quand `ids` quittent la liste : le suivant, sinon le
   * précédent, comme Thunderbird (lot R2) ; `null` si la sélection n'est pas
   * touchée (suppression au survol d'un autre message).
   */
  const nextAfter = (ids: number[]): number | null => {
    const gone = new Set(ids);
    if (!selectedIds.some((id) => gone.has(id))) return null;
    const first = visible.findIndex((m) => gone.has(m.id));
    if (first < 0) return null;
    const after = visible.slice(first).find((m) => !gone.has(m.id));
    const before = visible.slice(0, first).reverse().find((m) => !gone.has(m.id));
    return (after ?? before)?.id ?? null;
  };

  /** Le message suivant prend la sélection : les flèches continuent depuis lui. */
  const selectNext = (next: number | null) => {
    if (next === null) return;
    setSelectedIds([next]);
    anchorId.current = next;
  };

  /**
   * Suppression définitive (« Éléments supprimés », indésirables), en tâche
   * de fond comme les déplacements (lot J11a), sans confirmation, comme
   * Thunderbird (lot R2) : seul « Vider le dossier » demande confirmation.
   */
  const deleteForeverIds = async (ids: number[]) => {
    hide(ids);
    setCurrent((c) => (c && ids.includes(c.id) ? null : c));
    try {
      const removed = await api.deleteForever(ids);
      // Dans la barre d'état, cumulé, comme les déplacements (lot RC2).
      if (removed > 0) setMoveNote((prev) => ({ where: "", n: prev && prev.where === "" ? prev.n + removed : removed, at: Date.now() }));
      const gone = new Set(ids);
      setMessages((list) => list.filter((m) => !gone.has(m.id)));
      setSearchResults((list) => (list ? list.filter((m) => !gone.has(m.id)) : list));
    } catch (e) {
      fail(e);
    } finally {
      hide(ids, false);
    }
    if (folderId) await reloadFromCache(folderId);
    void reloadFolders();
  };

  /**
   * Supprimer (touche Suppr, barre, clic droit) : vers « Éléments supprimés »,
   * ou définitivement depuis la corbeille et les indésirables (relecture
   * complète n° 40). Sans confirmation, brouillons compris, comme Thunderbird
   * (lot R2) : au clavier, une confirmation par message alourdissait le tri.
   */
  const deleteIds = (ids: number[]) => {
    // Une table construite une fois : un `find` par message coûtait n² (audit P3).
    const byId = new Map((searchResults ?? messages).map((m) => [m.id, m]));
    const inBin = (id: number) => {
      const m = byId.get(id);
      const role = m ? folderById.get(m.folderId)?.role : undefined;
      return role === "trash" || role === "junk";
    };
    const next = nextAfter(ids);
    const final = ids.filter(inBin);
    const others = ids.filter((id) => !inBin(id));
    if (others.length > 0) void moveIdsToRole(others, "trash", t("Éléments supprimés"));
    if (final.length > 0) void deleteForeverIds(final);
    // Après le vidage de la sélection par le déplacement (mêmes rendus).
    selectNext(next);
  };

  const quickDelete = (m: MessageSummary) => deleteIds(withConversations([m.id], threads));
  /** Message (affiché) rangé dans « Éléments supprimés ». */
  const inTrash = (id: number) => {
    const m = (searchResults ?? messages).find((x) => x.id === id);
    return !!m && folderById.get(m.folderId)?.role === "trash";
  };

  /** Restaurer : chaque message retourne dans son dossier d'origine, sinon dans la boîte de réception. */
  const restoreIds = (ids: number[]) => {
    // Comme un déplacement (lot R2) : les messages quittent tout de suite la
    // corbeille, le suivant est sélectionné, le serveur travaille ensuite.
    const next = nextAfter(ids);
    hide(ids);
    setSelectedIds([]);
    setCurrent((c) => (c && ids.includes(c.id) ? null : c));
    selectNext(next);
    return api
      .restoreMessages(ids)
      .then(async ({ report, toInbox }) => {
        const n = report.moved.length + (report.queued ?? 0);
        if (n > 0) {
          notify(
            n > 1 ? t("{n} éléments restaurés", { n }) : t("{n} élément restauré", { n }),
            toInbox > 0 ? t("{n} sans dossier d'origine connu : remis dans la boîte de réception", { n: toInbox }) : undefined,
          );
        }
        if ((report.queued ?? 0) > 0) refreshPending();
        if (report.failed.length > 0) {
          notify(t("{n} échec(s)", { n: report.failed.length }), report.failed.map((f) => f.reason).join("\n"), "error");
        }
        const failedIds = new Set(report.failed.map((f) => f.id));
        const gone = new Set(ids.filter((id) => !failedIds.has(id)));
        setMessages((list) => (list.some((m) => gone.has(m.id)) ? list.filter((m) => !gone.has(m.id)) : list));
        setSearchResults((list) => (list ? list.filter((m) => !gone.has(m.id)) : list));
        await reloadFolders();
        if (folderId) await reloadMessages(folderId);
      })
      .catch(fail)
      .finally(() => hide(ids, false));
  };

  /** Message (affiché) rangé dans le dossier des indésirables de son compte (lot SP1). */
  const inJunk = (id: number) => {
    const m = (searchResults ?? messages).find((x) => x.id === id);
    return !!m && folderById.get(m.folderId)?.role === "junk";
  };

  /**
   * « Signaler comme indésirable », ou « Ce n'est pas un indésirable » si
   * toute la sélection est dans les indésirables (lot SP1) : chaque
   * signalement est appris par le filtre. Pas de confirmation, mais
   * « Annuler » : signalement oublié, messages rendus à leur dossier.
   */
  const reportJunkIds = (ids: number[]) => {
    if (ids.length === 0) return;
    const junk = !ids.every(inJunk);
    const next = nextAfter(ids);
    hide(ids);
    setSelectedIds([]);
    setCurrent((c) => (c && ids.includes(c.id) ? null : c));
    selectNext(next);
    const where = junk ? t("Courrier indésirable") : t("Boîte de réception");
    void api
      .reportJunk(ids, junk)
      .then(async (report) => {
        await afterMove(report, where, ids);
        const movedFrom = new Set(report.moved.map((m) => m.oldId));
        const failed = new Set(report.failed.map((f) => f.id));
        const now = [...report.moved.map((m) => m.newId), ...ids.filter((id) => !movedFrom.has(id) && !failed.has(id))];
        const n = now.length;
        if (n === 0) return;
        const undo = async () => {
          dismissSlot("junk-report");
          // Le serveur met quelques secondes (recherche, déplacement) : on le dit tout de suite.
          replaceToast(
            "junk-undo",
            n > 1 ? t("Annulation de {n} signalements…", { n }) : t("Annulation du signalement…"),
            junk ? t("Retour au dossier d'origine.") : t("Retour dans les indésirables."),
            "info",
          );
          try {
            // Le backend retrouve chaque message là où il a été rangé et le
            // rend au dossier d'où il venait.
            const back = await api.undoJunk(report.undo);
            if (back.failed.length > 0) {
              replaceToast("move-failed", t("{n} échec(s)", { n: back.failed.length }), back.failed.map((f) => f.reason).join("\n"), "error");
            }
            await reloadFolders();
            if (folderId) await reloadMessages(folderId);
          } catch (e) {
            fail(e);
          } finally {
            dismissSlot("junk-undo");
          }
        };
        dispatchInSlot(
          "junk-report",
          <Toast>
            <ToastTitle action={<Link onClick={() => void undo()}>{t("Annuler")}</Link>}>
              {junk
                ? n > 1
                  ? t("{n} messages signalés comme indésirables", { n })
                  : t("Message signalé comme indésirable")
                : n > 1
                  ? t("{n} messages signalés comme légitimes", { n })
                  : t("Message signalé comme légitime")}
            </ToastTitle>
            <ToastBody>{t("Librix Mail en tient compte pour reconnaître les indésirables.")}</ToastBody>
          </Toast>,
          { intent: "success", timeout: 8000 },
        );
      })
      .catch(fail)
      .finally(() => hide(ids, false));
  };

  /** Clic droit › Signaler : toute la sélection si le message en fait partie, sinon lui seul. */
  const menuJunk = (m: MessageSummary) => reportJunkIds(selectionWith(m));

  /** Clic droit › Restaurer : comme Supprimer, toute la sélection qui contient le message. */
  const menuRestore = (m: MessageSummary) => restoreIds(selectionWith(m));

  /** Clic droit › Supprimer : toute la sélection si le message en fait partie, sinon lui seul. */
  const menuDelete = (m: MessageSummary) => deleteIds(selectionWith(m));

  /** Règle préremplie depuis un message (clic droit), ouverte dans Paramètres › Règles. */
  const [ruleDraft, setRuleDraft] = useState<Rule | null>(null);
  const createRule = (m: MessageSummary, from: "sender" | "subject") => {
    const rule = newRule(m.accountId);
    if (from === "sender") {
      rule.name = m.fromName || m.fromEmail;
      rule.conditions = [{ field: "from", op: "contains", value: m.fromEmail }];
    } else {
      // Objet sans « RE : », « TR : »… pour viser toute la conversation.
      const subject = m.subject.replace(/^\s*((re|tr|fw|fwd|aw|wg|sv)\s*:\s*)+/i, "").trim();
      rule.name = subject;
      rule.conditions = [{ field: "subject", op: "contains", value: subject }];
    }
    setRuleDraft(rule);
    setSettingsOpen(true);
  };

  const selectAll = (all: boolean) => {
    setSelectedIds(all ? visible.map((m) => m.id) : []);
    anchorId.current = null;
  };

  /** Menu de sélection (comme Mailo) : parmi les messages affichés. */
  const selectWhere = (which: "all" | "none" | "unread" | "read") => {
    const chosen = which === "all" ? visible : which === "none" ? [] : visible.filter((m) => m.flags.seen === (which === "read"));
    setSelectedIds(chosen.map((m) => m.id));
    anchorId.current = null;
  };

  // ---------------------------------------------------------- barre de gauche

  /** Vue affichée : courrier, agenda ou contacts. */
  const [view, setView] = useState<"mail" | "calendar" | "contacts">("mail");
  /** Incrémenté à chaque synchronisation des contacts et de l'agenda. */
  const [pimVersion, setPimVersion] = useState(0);
  // Rappels des rendez-vous (notifications), d'après les agendas en cache.
  useReminders(pimVersion, notify);
  // Nouvelle version publiée (lot K1).
  const update = useUpdateCheck();
  const [pimSyncing, setPimSyncing] = useState(false);
  const pimRunning = useRef(false);

  /** Relit carnets et agendas sur les serveurs (CardDAV/CalDAV). */
  const syncPim = async (manual = false) => {
    if (pimRunning.current) return;
    pimRunning.current = true;
    setPimSyncing(true);
    try {
      const report = await api.pimSync();
      // Invitations déposées dans l'agenda par le serveur (lot H1b) : signalées une fois.
      api
        .events()
        .then((events) => {
          const fresh = newInvitations(events, accounts.map((a) => a.email));
          announceInvitations(fresh, eventWhen);
          for (const e of fresh.slice(0, 3)) notify(t("Nouvelle invitation : {title}", { title: e.summary || t("(sans titre)") }), eventWhen(e));
        })
        .catch(() => {});
      // Agenda trouvé sur un autre site que la messagerie (audit S17) : une question, gardée.
      const question = report.questions?.[0];
      if (question) {
        const account = accounts.find((a) => a.id === question.accountId);
        setDialog(
          <AnswerDialog
            title={t("Agenda trouvé sur {site}", { site: question.site })}
            message={t(
              "La recherche de l'agenda et des contacts du compte « {account} » a trouvé {site}, qui n'est pas le serveur de sa messagerie. Lui envoyer le mot de passe du compte ? Répondez non si vous ne connaissez pas ce site.",
              { account: account?.name ?? question.accountId, site: question.site },
            )}
            yes={t("Envoyer le mot de passe")}
            no={t("Ne pas l'envoyer")}
            onAnswer={async (yes) => {
              await api.answerDavSite(question.accountId, question.site, yes);
              if (yes) window.dispatchEvent(new Event("librix:pim-sync"));
            }}
            onClose={() => setDialog(null)}
          />,
        );
      }
      const shown = report.errors.filter((e) => manual || !isNetworkError(e.message));
      if (shown.length > 0) {
        const name = (id: string) => accounts.find((a) => a.id === id)?.name ?? id;
        notify(t("Contacts et agenda"), shown.map((e) => t("{account} : {error}", { account: name(e.accountId), error: e.message })).join("\n"), "error");
      }
    } catch (e) {
      if (manual) fail(e);
    } finally {
      pimRunning.current = false;
      setPimSyncing(false);
      setPimVersion((v) => v + 1);
    }
  };
  /** « Synchroniser » de la barre latérale (lot IFD) : dossiers, liste affichée, agendas et contacts. */
  const syncAll = () => {
    // Demandé par l'utilisateur : la liste affichée est relue en entier (lot VS4).
    fullSyncNext.current = true;
    void reloadFolders();
    if (folderRef.current) void reloadMessages(folderRef.current);
    void syncPim(true);
  };
  const syncPimRef = useRef(syncPim);
  syncPimRef.current = syncPim;

  // Connexion ou déconnexion Google depuis les paramètres : relecture immédiate.
  useEffect(() => {
    const again = () => syncPimRef.current(true);
    window.addEventListener("librix:pim-sync", again);
    return () => window.removeEventListener("librix:pim-sync", again);
  }, []);

  // Rendez-vous, tâche ou contact enregistré ou supprimé dans cette fenêtre
  // (agenda, tâches, invitation) : tout ce qui les affiche est relu (lot AG).
  useEffect(() => {
    const changed = () => setPimVersion((v) => v + 1);
    window.addEventListener(PIM_CHANGED, changed);
    return () => window.removeEventListener(PIM_CHANGED, changed);
  }, []);

  /** Personne à ajouter aux contacts, venue d'un message (lot « Ajouter aux contacts »). */
  const [contactPrefill, setContactPrefill] = useState<ContactPrefill | null>(null);

  const openView = (next: "calendar" | "contacts") => {
    setCalendarDay(null);
    setView(next);
    void syncPimRef.current();
  };

  // Colonne Agenda de la vue courrier (lot AG) : affichée ou non, choix gardé.
  const [agendaShown, setAgendaShown] = useState(loadAgendaShown);
  const toggleAgenda = () =>
    setAgendaShown((shown) => {
      saveAgendaShown(!shown);
      return !shown;
    });
  /** Jour sur lequel ouvrir l'agenda (clic dans la colonne) ; null : aujourd'hui. */
  const [calendarDay, setCalendarDay] = useState<number | null>(null);
  const openCalendarDay = (day: number) => {
    openView("calendar");
    setCalendarDay(day);
  };

  /** Compte affiché seul (clic sur son avatar dans le bandeau), sinon tous. */
  const [focusAccount, setFocusAccount] = useState<string | null>(null);

  const showUnified = () => {
    setView("mail");
    setFocusAccount(null);
    if (!unifiedView) changeUnifiedView(true);
    setSearch("");
    setFolderId(unifiedId("inbox"));
  };

  /** Vue du compte seul : ses dossiers uniquement, sans les dossiers unifiés. */
  const showAccount = (accountId: string) => {
    const inbox = folders.find((f) => f.accountId === accountId && f.role === "inbox");
    setSearch("");
    setView("mail");
    setFocusAccount(accountId);
    if (unifiedView) changeUnifiedView(false);
    if (inbox) setFolderId(inbox.id);
  };

  const allSeen = selectedMessages.length > 0 && selectedMessages.every((m) => m.flags.seen);
  const allFlagged = selectedMessages.length > 0 && selectedMessages.every((m) => m.flags.flagged);

  const toggleSeen = async () => {
    await whenAccepted(
      api.setSeen(actionIds, !allSeen),
      () => {
        patchList((list) => withFlag(list, actionIds, "seen", !allSeen));
        if (!allSeen) announcedSeen(actionIds);
        void reloadFolders();
      },
      fail,
      refreshPending,
    );
  };

  /** Clic droit : la sélection si le message en fait partie, sinon lui seul. */
  const selectionWith = (m: MessageSummary) => withConversations(selectedSet.has(m.id) ? selectedIds : [m.id], threads);

  /**
   * Clic droit › Déplacer : sous-menu avec les dossiers récents, la recherche
   * parmi les dossiers de tous les comptes, et « Créer un dossier… » (lot Q).
   */
  const movePanel = (m: MessageSummary, close: () => void) => {
    const ids = selectionWith(m);
    const chosen = new Set(ids);
    const sources = new Set(messages.filter((x) => chosen.has(x.id)).map((x) => x.folderId));
    return (
      <MovePicker
        accounts={accounts}
        folders={folders}
        exclude={sources.size === 1 ? sources : new Set<string>()}
        onMove={(target) => {
          close();
          void moveTo(target, ids);
        }}
        onCreate={(name) => {
          close();
          createFolderAndMove(m.accountId, name, ids);
        }}
      />
    );
  };

  /**
   * « Créer un dossier… » du sous-menu Déplacer : nom et compte choisis (celui
   * du message par défaut), dossier créé au premier niveau du compte, puis
   * messages déplacés dedans (lot Q).
   */
  const createFolderAndMove = (accountId: string, initial: string, ids: number[]) => {
    setDialog(
      <NewFolderDialog
        accounts={accounts}
        initialAccount={accountId}
        initialName={initial}
        onSubmit={async (target, name) => {
          const listing = await api.createFolder(target, null, name);
          applyListing(listing);
          notify(t("Dossier créé"), name);
          const created = listing.folders.find((f) => f.accountId === target && f.parentId === null && f.name === name);
          if (created) void moveTo(created.id, ids);
        }}
        onClose={() => setDialog(null)}
      />,
    );
  };

  /** Clic droit › Marquer comme lu / non lu : d'après l'état du message cliqué. */
  const menuSeen = async (m: MessageSummary) => {
    const ids = selectionWith(m);
    const seen = !m.flags.seen;
    await whenAccepted(
      api.setSeen(ids, seen),
      () => {
        patchList((list) => withFlag(list, ids, "seen", seen));
        if (seen) announcedSeen(ids);
        void reloadFolders();
      },
      fail,
      refreshPending,
    );
  };

  /** Clic droit › indicateur : d'après l'état du message cliqué. */
  const menuFlag = async (m: MessageSummary) => {
    const ids = selectionWith(m);
    const flagged = !m.flags.flagged;
    await whenAccepted(
      api.setFlagged(ids, flagged),
      () => {
        patchList((list) => withFlag(list, ids, "flagged", flagged));
      },
      fail,
      refreshPending,
    );
  };

  /** Pose ou retire une étiquette (lot ET) ; l'affichage suit si le backend accepte. */
  const setLabel = async (ids: number[], key: string, on: boolean) => {
    await whenAccepted(
      api.setLabel(ids, key, on),
      () => patchList((list) => withKeyword(list, ids, key, on)),
      fail,
      refreshPending,
    );
  };

  /** Met les messages `ids` de côté jusqu'à `at` (secondes Unix), lot PT. */
  const snoozeIds = async (ids: number[], at: number) => {
    const chosen = new Set(ids);
    const list = [...messages, ...(searchResults ?? [])].filter((m, i, all) => chosen.has(m.id) && all.findIndex((x) => x.id === m.id) === i);
    if (list.length === 0) return;
    hide(ids);
    setSelectedIds([]);
    setCurrent((c) => (c && ids.includes(c.id) ? null : c));
    try {
      const n = await snooze(laterDepsRef.current, list, at);
      notify(
        n > 1 ? t("{n} messages mis de côté", { n }) : t("Message mis de côté"),
        t("Retour dans la boîte de réception : {when}", { when: longDate(at) }),
      );
    } catch (e) {
      fail(e);
    } finally {
      hide(ids, false);
      if (folderId) await reloadMessages(folderId);
      void reloadFolders();
    }
  };
  /** Fenêtre « Choisir la date et l'heure » du retour. */
  const chooseLater = (ids: number[]) =>
    setDialog(<LaterDialog onPick={(at) => void snoozeIds(ids, at)} onClose={() => setDialog(null)} />);

  /** Clic droit › Me le rappeler plus tard : la sélection si le message en fait partie. */
  const laterPanel = (m: MessageSummary, close: () => void) => {
    const ids = selectionWith(m);
    return <LaterPanel onPick={(at) => void snoozeIds(ids, at)} onChoose={() => chooseLater(ids)} close={close} />;
  };

  /** Retire toutes les étiquettes montrées des messages `ids` (les marques cachées restent). */
  const clearLabels = async (ids: number[]) => {
    const chosen = new Set(ids);
    const keys = new Set(
      [...messages, ...(searchResults ?? [])]
        .filter((m) => chosen.has(m.id))
        .flatMap((m) => labelsOf(m.flags.keywords, labelViews).map((l) => l.key)),
    );
    for (const key of keys) await setLabel(ids, key, false);
  };

  /** Mots-clés des messages `ids`, pour l'état des cases du menu « Étiqueter ». */
  const keywordsOf = (ids: number[]) => {
    const chosen = new Set(ids);
    return [...messages, ...(searchResults ?? [])].filter((m) => chosen.has(m.id)).map((m) => m.flags.keywords);
  };

  /** Clic droit › Étiqueter : la sélection si le message en fait partie, sinon lui seul. */
  const labelPanel = (m: MessageSummary, close: () => void) => {
    const ids = selectionWith(m);
    const lists = keywordsOf(ids);
    return (
      <LabelPanel
        views={labelViews}
        state={(key) => labelState(lists, key)}
        onToggle={(key, on) => void setLabel(ids, key, on)}
        onClear={() => void clearLabels(ids)}
        close={close}
      />
    );
  };

  const toggleFlag = async () => {
    await whenAccepted(
      api.setFlagged(actionIds, !allFlagged),
      () => {
        patchList((list) => withFlag(list, actionIds, "flagged", !allFlagged));
      },
      fail,
      refreshPending,
    );
  };

  /**
   * Ce que fait chaque raccourci de la vue Mail : une seule table, pour les
   * touches et pour la palette de commandes (lot IFP).
   */
  const shortcutActions = (): Partial<Record<ShortcutId, () => void>> => {
    const some = selectedIds.length > 0;
    return {
      compose: startCompose,
      reply: () => startReply("reply"),
      replyAll: () => startReply("replyAll"),
      forward: () => startReply("forward"),
      seen: () => some && void toggleSeen(),
      flag: () => some && void toggleFlag(),
      archive: () => some && moveToRole("archive", t("Archive")),
      delete: () => some && deleteIds(actionIds),
      junk: () => some && reportJunkIds(actionIds),
      // Suivant, précédent : comme les flèches dans la liste (pages chargées au besoin).
      next: () => listKey("ArrowDown"),
      previous: () => listKey("ArrowUp"),
      search: () => document.querySelector<HTMLInputElement>(".list-search input")?.focus(),
      help: () => setShortcutsOpen(true),
    };
  };

  // Raccourcis clavier (lot V ; Suppr depuis le lot F5). Seulement dans la vue
  // Mail, hors d'un champ de saisie, sans paramètres ni fenêtre de dialogue
  // ouverts : la sélection de mails reste en mémoire dans l'agenda ou les
  // contacts, et une lettre ne doit pas agir sur elle à l'insu de
  // l'utilisateur (relecture F5).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement;
      const covered = settingsOpen || dialog !== null || shortcutsOpen || paletteOpen;
      // F6, Maj+F6 (lot IF2) : zone suivante ou précédente, dans tous les modules,
      // champs de saisie compris ; pas sous un dialogue ni dans un menu.
      if (isZoneKey(e) && !target.closest("[role='dialog'], [role='menu']") && !covered) {
        if (focusNextZone(e.shiftKey)) e.preventDefault();
        return;
      }
      const id = shortcutFor(e);
      // Ctrl+K (lot IFP) et F1 (lot IF7) : palette de commandes et aide, dans tous
      // les modules, champs de saisie compris ; pas sous un dialogue ni dans un menu.
      if (id === "palette" || isHelpKey(e)) {
        if (covered || target.closest("[role='dialog'], [role='menu']")) return;
        e.preventDefault();
        if (id === "palette") setPaletteOpen(true);
        else setShortcutsOpen(true);
        return;
      }
      if (target.closest("input, textarea, select, [contenteditable], [role='dialog'], [role='menu']")) return;
      if (covered) return;
      // « ? » : l'aide aussi dans l'agenda et les contacts (lot IF7).
      if (id === "help") {
        e.preventDefault();
        setShortcutsOpen(true);
        return;
      }
      if (view !== "mail") return;
      if (id === null) return;
      // Étiquettes au clavier (lot ET) : 1 à 9 dans l'ordre de la liste, 0 pour toutes les retirer.
      if (id === "label" || id === "unlabel") {
        if (selectedIds.length === 0) return;
        e.preventDefault();
        if (id === "unlabel") return void clearLabels(actionIds);
        const view = labelViews[Number(e.key) - 1];
        if (!view) return;
        const lists = keywordsOf(actionIds);
        void setLabel(actionIds, view.key, labelState(lists, view.key) !== true);
        return;
      }
      const action = shortcutActions()[id];
      if (!action) return;
      e.preventDefault();
      action();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  /**
   * Commandes de la palette (lot IFP) : celles des raccourcis, puis les modules
   * et les réglages. Une commande sans objet dans le contexte reste affichée,
   * avec la raison.
   */
  const paletteCommands = (): PaletteCommand[] => {
    const elsewhere = view === "mail" ? undefined : t("Disponible dans le courrier");
    const noSelection = elsewhere ?? (selectedIds.length > 0 ? undefined : t("Aucun message sélectionné"));
    const noMessage = elsewhere ?? (current ? undefined : t("Aucun message ouvert"));
    // Imprimer et passer d'un lien à l'autre appartiennent au volet de lecture,
    // qui écoute les touches : la palette lui envoie celle du raccourci.
    const press = (key: string, ctrlKey = false) => () =>
      document.body.dispatchEvent(new KeyboardEvent("keydown", { key, ctrlKey, bubbles: true }));
    return [
      ...shortcutCommands(
        {
          ...shortcutActions(),
          unlabel: () => void clearLabels(actionIds),
          print: press("p", true),
          link: press("l"),
        },
        {
          reply: noMessage,
          replyAll: noMessage,
          forward: noMessage,
          print: noMessage,
          link: noMessage,
          seen: noSelection,
          flag: noSelection,
          archive: noSelection,
          delete: noSelection,
          junk: noSelection,
          unlabel: noSelection,
          next: elsewhere,
          previous: elsewhere,
          search: elsewhere,
        },
      ),
      { id: "view-mail", label: t("Courrier"), run: () => setView("mail") },
      { id: "view-calendar", label: t("Agenda"), run: () => openView("calendar") },
      { id: "view-contacts", label: t("Contacts"), run: () => openView("contacts") },
      { id: "sync", label: t("Tout synchroniser"), run: syncAll },
      {
        id: "theme",
        label: theme.dark ? t("Thème clair") : t("Thème sombre"),
        run: () => theme.setMode(theme.dark ? "light" : "dark"),
      },
      { id: "settings", label: t("Comptes et paramètres"), run: () => setSettingsOpen(true) },
    ];
  };

  /** Touche transmise à la liste des messages, qui prend le focus. */
  const listKey = (key: string) => {
    const list = document.querySelector<HTMLElement>(".list-scroll[role='listbox']");
    if (!list) return;
    list.focus();
    list.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
  };

  const startDrag = (id: number) => {
    // On glisse toute la sélection si l'élément en fait partie, sinon lui seul.
    if (selectedSet.has(id)) setDraggingIds(actionIds);
    else {
      setSelectedIds([id]);
      setDraggingIds([id]);
    }
  };

  /** Bascule vue unifiée / comptes séparés, en gardant un dossier équivalent sélectionné. */
  const changeUnifiedView = (unified: boolean) => {
    setUnifiedView(unified);
    try {
      localStorage.setItem("librix.unifiedView", unified ? "1" : "0");
    } catch {
      // stockage indisponible : le choix vaut pour cette session
    }
    if (!unified && isUnified(folderId)) {
      // Dossier unifié → le même dossier du premier compte.
      setFolderId(members(folderId, folders)[0]?.id ?? folders[0]?.id ?? null);
    } else if (unified && accounts.length > 1) {
      // Dossier spécial d'un compte → son dossier unifié.
      const f = folderId ? folderById.get(folderId) : undefined;
      if (f && f.role !== "custom" && !f.parentId) setFolderId(unifiedId(f.role));
    }
  };

  // ---------------------------------------------------------- dossiers (clic droit)

  const applyListing = (listing: FolderListing) => {
    setFolders(listing.folders);
    applyErrors(listing.errors, new Set(listing.folders.map((f) => f.accountId)).size);
    pickFolder(listing.folders);
  };

  const createFolder = (accountId: string, parent: Folder | null) => {
    const where = parent?.name ?? accounts.find((a) => a.id === accountId)?.name ?? accountId;
    setDialog(
      <PromptDialog
        title={parent ? t("Nouveau sous-dossier") : t("Nouveau dossier")}
        label={t("Nom du dossier, dans « {where} »", { where })}
        confirm={t("Créer")}
        onSubmit={async (name) => {
          applyListing(await api.createFolder(accountId, parent?.id ?? null, name));
          notify(t("Dossier créé"), name);
        }}
        onClose={() => setDialog(null)}
      />,
    );
  };

  const renameFolder = (f: Folder) =>
    setDialog(
      <PromptDialog
        title={t("Renommer le dossier")}
        label={t("Nouveau nom")}
        confirm={t("Renommer")}
        initial={f.name}
        onSubmit={async (name) => {
          if (name === f.name) return;
          const wasShown = folderRef.current === f.id;
          const listing = await api.renameFolder(f.id, name);
          applyListing(listing);
          if (wasShown) {
            const renamed = listing.folders.find((x) => x.accountId === f.accountId && x.parentId === f.parentId && x.name === name);
            if (renamed) setFolderId(renamed.id);
          }
          notify(t("Dossier renommé"), t("« {from} » → « {to} »", { from: f.name, to: name }));
        }}
        onClose={() => setDialog(null)}
      />,
    );

  const moveFolder = (f: Folder) => {
    const own = folders.filter((x) => x.accountId === f.accountId);
    // Ni lui-même, ni un de ses sous-dossiers, ni son parent actuel.
    const isUnder = (x: Folder): boolean => {
      let parent = x.parentId;
      while (parent) {
        if (parent === f.id) return true;
        parent = own.find((y) => y.id === parent)?.parentId ?? null;
      }
      return false;
    };
    const targets = own.filter((x) => x.id !== f.id && !isUnder(x) && x.id !== f.parentId);
    const choices = [
      ...(f.parentId ? [{ value: "", label: t("Au premier niveau du compte") }] : []),
      ...targets.map((x) => ({ value: x.id, label: `${"\u2003".repeat(x.depth)}${x.name}` })),
    ];
    if (choices.length === 0) {
      notify(t("Aucune destination possible"), f.name, "info");
      return;
    }
    setDialog(
      <ChoiceDialog
        title={t("Déplacer « {name} »", { name: f.name })}
        label={t("Dans le dossier")}
        confirm={t("Déplacer")}
        choices={choices}
        onSubmit={async (target) => {
          const listing = await api.moveFolder(f.id, target || null);
          applyListing(listing);
          if (folderRef.current === f.id) {
            const moved = listing.folders.find(
              (x) => x.accountId === f.accountId && x.name === f.name && x.parentId === (target || null),
            );
            if (moved) setFolderId(moved.id);
          }
          notify(
            t("Dossier déplacé"),
            target
              ? t("« {from} » → « {to} »", { from: f.name, to: folders.find((x) => x.id === target)?.name ?? "" })
              : t("« {from} » → « premier niveau »", { from: f.name }),
          );
        }}
        onClose={() => setDialog(null)}
      />,
    );
  };

  // ---------------------------------------------------------- relances (lot RL)

  /**
   * Relances relues dans le backend (qui retire celles qui ont reçu une
   * réponse) ; celles qui arrivent à échéance sont annoncées une fois.
   */
  const reloadFollowUps = useCallback(() => {
    api.followUps().then((list) => {
      setFollowUps(list);
      const due = newlyDue(list, Math.floor(Date.now() / 1000), announcedFollowUps.current);
      if (due.length === 0) return;
      const title = due.length > 1 ? t("{n} messages sans réponse", { n: due.length }) : t("Pas de réponse");
      const body =
        due.length > 1
          ? t("Ils attendent dans « À relancer ».")
          : t("« {subject} » attend toujours une réponse.", { subject: due[0].subject || t("(sans objet)") });
      notify(title, body, "info");
      api.showReminder(title, body).catch(() => {});
    }, () => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  // Toutes les minutes (échéances) ; les réponses arrivent avec la synchronisation.
  useEffect(() => {
    const first = window.setTimeout(reloadFollowUps, 10_000);
    const timer = window.setInterval(reloadFollowUps, 60_000);
    return () => {
      window.clearTimeout(first);
      window.clearInterval(timer);
    };
  }, [reloadFollowUps]);
  // Plus rien de suivi : retour à la liste des messages.
  useEffect(() => {
    if (followUps.length === 0) setShowFollowUps(false);
  }, [followUps.length]);

  /** Suit les messages envoyés `ids` jusqu'à `at`, ou ne les suit plus (`null`). */
  const setFollowUpIds = async (ids: number[], at: number | null) => {
    try {
      await api.followUpSet(ids, at);
      reloadFollowUps();
      if (at === null) notify(t("Relance retirée"), "", "info");
      else notify(t("Relance prévue"), t("Échéance : {when}", { when: longDate(at) }), "success");
    } catch (e) {
      fail(e);
    }
  };
  const chooseFollowUp = (ids: number[]) =>
    setDialog(<FollowUpDialog onPick={(at) => void setFollowUpIds(ids, at)} onClose={() => setDialog(null)} />);

  /** Clic droit › Me prévenir si pas de réponse, sur un message envoyé (ou la sélection qui le contient). */
  const followUpPanel = (m: MessageSummary, close: () => void) => {
    const ids = selectionWith(m);
    return (
      <FollowUpPanel
        due={followUpOf(followUps, m.id)?.due ?? null}
        onPick={(at) => void setFollowUpIds(ids, at)}
        onChoose={() => chooseFollowUp(ids)}
        onCancel={() => void setFollowUpIds(ids, null)}
        close={close}
      />
    );
  };
  /** Seuls les messages d'« Éléments envoyés » se suivent. */
  const followable = (m: MessageSummary) => folderById.get(m.folderId)?.role === "sent";

  /** « Relancer » : réponse au message envoyé, à tous ses destinataires (citation comprise si sa copie est en cache). */
  const followUpNow = (f: FollowUp) => {
    if (f.sentId === null) {
      openComposeWindow(followUpDraft(f)).catch(fail);
      return;
    }
    api
      .getMessage(f.sentId)
      .then(withViews)
      .then((m) => openComposeWindow(replyDraft("replyAll", m, accounts)))
      .catch(() => openComposeWindow(followUpDraft(f)).catch(fail));
  };
  const cancelFollowUp = (f: FollowUp) => {
    api.followUpCancel(f.accountId, f.messageId).then(() => {
      reloadFollowUps();
      notify(t("Relance retirée"), f.subject || t("(sans objet)"), "info");
    }, fail);
  };
  const followUpsDue = followUps.filter((f) => isDue(f, Math.floor(Date.now() / 1000))).length;

  // ---------------------------------------------------------- échecs d'envoi (lots E1, BE2)

  /** Envoi échoué : la rédaction est rouverte avec le message et la raison. */
  const reopenFailed = (e: FailedSend) => {
    notify(t("Message non envoyé"), t("{error} — le message est rouvert pour un nouvel essai.", { error: e.error }), "error");
    // La copie de secours de l'ancienne fenêtre n'est retirée qu'une fois la
    // nouvelle ouverte : celle-ci écrit aussitôt la sienne.
    openComposeWindow(failedInit(e.accountId, e.draft, e.attachments, e.answeredId, e.draftId, e.error))
      .then(() => api.clearDraftBackup(e.window))
      .catch(() => {
        // fenêtre non ouverte : la copie de secours reste proposée au prochain démarrage
      });
  };
  const reopenFailedRef = useRef(reopenFailed);
  reopenFailedRef.current = reopenFailed;

  /** Échecs définitifs gardés par la boîte d'envoi (lot BE2), chacun repris une seule fois. */
  const takeFailed = useCallback(() => {
    api.takeFailedSends().then((list) => list.forEach((e) => reopenFailedRef.current(e)), () => {});
  }, []);
  // À l'ouverture : ceux d'une session précédente, ou dont l'avis est parti trop tôt.
  useEffect(() => takeFailed(), [takeFailed]);

  // ---------------------------------------------------------- messages programmés (lot W2)

  const reloadScheduled = useCallback(() => {
    api.scheduledList().then(setScheduled, () => {});
  }, []);
  useEffect(() => reloadScheduled(), [reloadScheduled]);
  // Plus rien à envoyer : retour à la liste des messages.
  useEffect(() => {
    if (scheduled.length === 0) setShowScheduled(false);
  }, [scheduled.length]);

  /** Modifier : retiré du programme et rouvert dans la rédaction. */
  const editScheduled = (item: ScheduledItem) => {
    api.unschedule(item.id).then((m) => {
      reloadScheduled();
      if (!m) return notify(t("Déjà parti"), t("Ce message a été envoyé entre-temps."), "info");
      openComposeWindow(failedInit(m.accountId, m.draft, m.attachments, m.answeredId, null, "")).catch(fail);
    }, fail);
  };

  const sendScheduledNow = (item: ScheduledItem) => {
    api.sendScheduledNow(item.id).then((done) => {
      reloadScheduled();
      if (done) notify(t("Envoi en cours…"), item.subject || t("(sans objet)"), "info");
      else notify(t("Déjà parti"), t("Ce message a été envoyé entre-temps."), "info");
    }, fail);
  };

  /**
   * Supprimer (lot BE3) : retiré tout de suite, sans confirmation ; « Annuler »
   * dans l'avis le reprogramme à son heure (ou dès que possible si elle est
   * passée entre-temps). Un message en attente d'un nouvel essai revient
   * comme un message programmé.
   */
  const deleteScheduled = (item: ScheduledItem) => {
    api.unschedule(item.id).then((m) => {
      reloadScheduled();
      if (!m) return notify(t("Déjà parti"), t("Ce message a été envoyé entre-temps."), "info");
      const toastId = `unscheduled-${item.id}`;
      const restore = () => {
        dismissToast(toastId);
        const sendAt = Math.max(item.sendAt, Math.ceil(Date.now() / 1000));
        // Reprogrammation impossible : le message n'est jamais perdu, il revient dans la rédaction.
        api.scheduleSend(m.accountId, m.draft, m.answeredId, m.attachments, sendAt).then(reloadScheduled, (e) => {
          notify(t("Message non reprogrammé"), t("{error} — le message est rouvert pour le programmer de nouveau.", { error: String(e) }), "error");
          openComposeWindow(failedInit(m.accountId, m.draft, m.attachments, m.answeredId, null, "")).catch(fail);
        });
      };
      dispatchToast(
        <Toast>
          <ToastTitle action={<Link onClick={restore}>{t("Annuler@@action")}</Link>}>{t("Message supprimé")}</ToastTitle>
          <ToastBody>{item.subject || t("(sans objet)")}</ToastBody>
        </Toast>,
        { toastId, intent: "info", timeout: 8000 },
      );
    }, fail);
  };

  const deleteFolder = (f: Folder) =>
    setDialog(
      <ConfirmDialog
        title={t("Supprimer le dossier")}
        message={t("Le dossier « {name} » et tous ses messages ({total}) seront supprimés définitivement du serveur.", {
          name: f.name,
          total: f.total,
        })}
        confirm={t("Supprimer")}
        onConfirm={async () => {
          applyListing(await api.deleteFolder(f.id));
          notify(t("Dossier supprimé"), f.name);
        }}
        onClose={() => setDialog(null)}
      />,
    );

  /**
   * Vide des dossiers en tâche de fond, les comptes en parallèle (lot R2) :
   * leurs messages quittent la liste et leurs compteurs passent à zéro tout
   * de suite ; un compte en échec est signalé, les autres sont vidés.
   */
  const emptyInBackground = async (list: Folder[], label: string) => {
    const emptied = new Set(list.map((f) => f.id));
    const gone = new Set((searchResults ?? messages).filter((m) => emptied.has(m.folderId)).map((m) => m.id));
    setMessages((l) => l.filter((m) => !emptied.has(m.folderId)));
    setSearchResults((l) => (l ? l.filter((m) => !emptied.has(m.folderId)) : l));
    setSelectedIds((sel) => sel.filter((id) => !gone.has(id)));
    setCurrent((c) => (c && emptied.has(c.folderId) ? null : c));
    setFolders((fs) => fs.map((f) => (emptied.has(f.id) ? { ...f, total: 0, unread: 0 } : f)));
    const results = await Promise.allSettled(list.map((f) => api.emptyFolder(f.id)));
    const removed = results.reduce((n, r) => n + (r.status === "fulfilled" ? r.value : 0), 0);
    const errors = results.flatMap((r) => (r.status === "rejected" ? [String(r.reason)] : []));
    if (errors.length > 0) notify(t("{n} échec(s)", { n: errors.length }), errors.join("\n"), "error");
    if (errors.length < list.length) notify(
      t("« {label} » vidé", { label }),
      removed > 1 ? t("{n} éléments supprimés", { n: removed }) : t("{n} élément supprimé", { n: removed }),
    );
    await reloadFolders();
    if (folderRef.current) void reloadMessages(folderRef.current);
  };

  const emptyFolders = (list: Folder[], label: string) => {
    const total = list.reduce((n, f) => n + f.total, 0);
    setDialog(
      <ConfirmDialog
        title={t("Vider « {label} »", { label })}
        message={
          list.length > 1
            ? total > 1
              ? t("{n} éléments seront supprimés définitivement dans {accounts} comptes. Cette action est irréversible.", { n: total, accounts: list.length })
              : t("{n} élément sera supprimé définitivement dans {accounts} comptes. Cette action est irréversible.", { n: total, accounts: list.length })
            : total > 1
              ? t("{n} éléments seront supprimés définitivement. Cette action est irréversible.", { n: total })
              : t("{n} élément sera supprimé définitivement. Cette action est irréversible.", { n: total })
        }
        confirm={t("Vider")}
        onConfirm={async () => {
          // La fenêtre se ferme tout de suite : vidage en tâche de fond (lot R2).
          void emptyInBackground(list, label);
        }}
        onClose={() => setDialog(null)}
      />,
    );
  };

  // ---------------------------------------------------------- import et export (lot E8a)

  /** Ce message, ou toute la sélection s'il en fait partie, en `.eml` dans Téléchargements. */
  const exportMessages = async (m: MessageSummary) => {
    const ids = selectionWith(m);
    try {
      const paths = await api.exportEml(ids);
      notify(
        paths.length > 1 ? t("{n} messages enregistrés dans Téléchargements", { n: paths.length }) : t("Message enregistré dans Téléchargements"),
        paths.length === 1 ? paths[0] : undefined,
      );
    } catch (e) {
      notify(t("Enregistrement impossible"), String(e), "error");
    }
  };

  const exportFolder = async (f: Folder) => {
    notify(t("Export de « {folder} » en cours…", { folder: f.name }), undefined, "info");
    try {
      const { path, count } = await api.exportMbox(f.id);
      notify(count > 1 ? t("{n} messages exportés", { n: count }) : t("{n} message exporté", { n: count }), path);
    } catch (e) {
      notify(t("Export impossible"), String(e), "error");
    }
  };

  const importMessages = (f: Folder) => {
    const input = document.createElement("input");
    input.type = "file";
    input.multiple = true;
    input.accept = ".eml,.mbox,.mbx,message/rfc822,application/mbox";
    input.onchange = async () => {
      const files = Array.from(input.files ?? []);
      if (files.length === 0) return;
      notify(t("Import dans « {folder} » en cours…", { folder: f.name }), undefined, "info");
      let imported = 0;
      let failed = 0;
      let error = "";
      for (const file of files) {
        try {
          // Même plafond que le backend, vérifié avant de lire le fichier.
          if (file.size > MAX_IMPORT_BYTES) throw t("Fichier trop volumineux : {limit} Mo au plus.", { limit: MAX_IMPORT_BYTES >> 20 });
          // Octets envoyés tels quels (audit P7) : ni base64 ni copie en texte.
          const report = await api.importMessages(f.id, new Uint8Array(await file.arrayBuffer()));
          imported += report.imported;
          failed += report.failed;
          if (report.error) error = report.error;
        } catch (e) {
          failed += 1;
          error = `${file.name} : ${String(e)}`;
        }
      }
      if (failed > 0) {
        notify(t("Import incomplet : {ok} importés, {failed} refusés", { ok: imported, failed }), error, "error");
      } else {
        notify(imported > 1 ? t("{n} messages importés", { n: imported }) : t("{n} message importé", { n: imported }), f.name);
      }
      await reloadFolders();
      if (folderRef.current) void reloadMessages(folderRef.current);
    };
    input.click();
  };

  // ---------------------------------------------------------- images distantes

  const showImages = async (m: Message) => {
    try {
      const updated = await api.showImages(m.id);
      setCurrent((cur) => (cur && cur.id === updated.id ? updated : cur));
    } catch (e) {
      notify(t("Images non affichées"), String(e), "error");
    }
  };

  /** « Toujours pour cet expéditeur » (lot IM) : ajouté aux expéditeurs de confiance, puis images affichées. */
  const trustSender = async (m: Message) => {
    const settings = loadSettings();
    saveSettings({ ...settings, imagesTrusted: withTrusted(settings.imagesTrusted, m.fromEmail) });
    await showImages(m);
  };

  /** Signature S/MIME examinée de nouveau (lot D1). */
  const checkSignature = async (m: Message, quiet: boolean) => {
    try {
      const updated = await api.checkSignature(m.id);
      setCurrent((cur) => (cur && cur.id === updated.id ? updated : cur));
    } catch (e) {
      if (!quiet) notify(t("Signature non vérifiée"), String(e), "error");
    }
  };

  // ---------------------------------------------------------- pièces jointes

  const openAttachment = async (m: Message, a: AttachmentInfo) => {
    try {
      await api.openAttachment(m.id, a.index);
    } catch (e) {
      notify(t("Ouverture impossible"), String(e), "error");
    }
  };

  const previewAttachment = async (m: Message, a: AttachmentInfo) => {
    try {
      await openPreviewWindow(m.id, a.index, a.name);
    } catch (e) {
      notify(t("Ouverture impossible"), String(e), "error");
    }
  };

  const saveAttachments = async (m: Message, list: AttachmentInfo[]) => {
    const saved: string[] = [];
    for (const a of list) {
      try {
        saved.push(await api.saveAttachment(m.id, a.index));
      } catch (e) {
        notify(t("Échec : {name}", { name: a.name }), String(e), "error");
      }
    }
    if (saved.length === 1) notify(t("Pièce jointe enregistrée"), saved[0]);
    else if (saved.length > 1) {
      // Dossier du premier fichier, séparateur « / » ou « \ » (relecture complète n° 49).
      const dir = saved[0].slice(0, Math.max(saved[0].lastIndexOf("/"), saved[0].lastIndexOf("\\")));
      notify(t("{n} pièces jointes enregistrées", { n: saved.length }), dir);
    }
  };

  // ---------------------------------------------------------- rédaction

  const startCompose = () => {
    if (accounts.length === 0) {
      notify(t("Aucun compte"), t("Ajoutez d'abord un compte dans les paramètres."), "info");
      return;
    }
    openComposeWindow(newDraft(currentAccount?.id ?? accounts[0].id)).catch(fail);
  };

  const startComposeRef = useRef(startCompose);
  startComposeRef.current = startCompose;
  useEffect(() => {
    if (!runningInTauri) return;
    const unlisten = listen("tray-compose", () => startComposeRef.current());
    return () => {
      unlisten.then((f) => f(), () => {});
    };
  }, []);

  // Alertes des serveurs IMAP (`[ALERT]` : quota, maintenance) : montrées
  // telles quelles, une fois par compte (relecture complète n° 22).
  const alertRef = useRef(notify);
  alertRef.current = notify;
  useEffect(() => {
    if (!runningInTauri) return;
    const unlisten = listen<{ account: string; text: string }>("server-alert", (e) =>
      alertRef.current(t("Message du serveur ({account})", { account: e.payload.account }), e.payload.text, "info"),
    );
    return () => {
      unlisten.then((f) => f(), () => {});
    };
  }, []);

  // Clic sur une notification du bureau (lot IF7b) : le backend a montré la
  // fenêtre ; ici, on l'amène sur ce que la notification annonçait.
  const openTargetRef = useRef<(target: NotificationTarget) => void>(() => {});
  openTargetRef.current = (target) => {
    if (settingsOpen || dialog !== null) return; // un formulaire est ouvert : on n'y touche pas
    if (target.kind === "message") {
      setView("mail");
      setSearch("");
      const shown = folderRef.current;
      const here = shown === target.folder || (shown !== null && isUnified(shown) && members(shown, foldersRef.current).some((f) => f.id === target.folder));
      if (here) {
        setSelectedIds([target.id]);
      } else {
        openOnArrival.current = target.id;
        setFolderId(target.folder);
      }
    } else if (target.kind === "inbox") {
      showAccount(target.account);
    } else if (target.kind === "day") {
      openCalendarDay(target.day);
    }
  };
  useEffect(() => {
    if (!runningInTauri) return;
    const unlisten = listen<NotificationTarget>(NOTIFICATION_OPENED, (e) => openTargetRef.current(e.payload));
    return () => {
      unlisten.then((f) => f(), () => {});
    };
  }, []);

  const startReply = (mode: "reply" | "replyAll" | "forward") => {
    // Citation : corps nettoyé demandé au backend s'il manque (audit P7).
    if (current) withViews(current).then((m) => openComposeWindow(replyDraft(mode, m, accounts)), fail);
  };

  /** Message envoyé depuis une fenêtre de rédaction. */
  const afterSend = (report: SendReport, accountId: string, answeredId: number | null) => {
    const n = report.recipients;
    notify(
      t("Message envoyé"),
      report.warning ??
        (report.savedIn
          ? n > 1
            ? t("{n} destinataires — copie dans « {folder} »", { n, folder: report.savedIn })
            : t("{n} destinataire — copie dans « {folder} »", { n, folder: report.savedIn })
          : n > 1
            ? t("{n} destinataires", { n })
            : t("{n} destinataire", { n })),
      report.warning ? "info" : "success",
    );
    if (answeredId !== null) {
      const mark = <T extends MessageSummary>(m: T): T =>
        m.id === answeredId ? { ...m, flags: { ...m.flags, answered: true } } : m;
      patchList((list) => list.map(mark));
      setCurrent((m) => (m ? mark(m) : m));
    }
    // Le dossier « Éléments envoyés » affiché se met à jour tout de suite.
    const sent = folders.find((f) => f.accountId === accountId && f.role === "sent");
    void reloadFolders();
    const shown = folderRef.current;
    if (shown && (shown === sent?.id || shown === unifiedId("sent"))) void reloadMessages(shown);
  };

  /**
   * Envoi retenu par son délai (lot W1) : avis avec le temps restant et
   * « Annuler », qui le rend à la rédaction tant qu'il n'est pas parti.
   */
  const announceHeldSend = (sendKey: string, until: number) => {
    const toastId = `send-${sendKey}`;
    const cancel = () => {
      dismissToast(toastId);
      api.cancelSend(sendKey).then((done) => {
        if (!done) notify(t("Trop tard pour annuler"), t("Le message est déjà parti."), "info");
      }, fail);
    };
    dispatchToast(
      <Toast>
        <HeldSendTitle until={until} onCancel={cancel} />
      </Toast>,
      // Un peu au-delà de l'heure d'envoi : « Envoi en cours… » reste lisible.
      { toastId, intent: "info", timeout: Math.max(0, until - Date.now()) + 1500 },
    );
  };

  /** Ce que signalent les fenêtres secondaires (envoi, déplacement, indicateurs). */
  const windowEventRef = useRef<(e: WindowEvent) => void>(() => {});
  windowEventRef.current = (e: WindowEvent) => {
    if (e.type === "sent") {
      afterSend(e.report, e.accountId, e.answeredId);
      // Relance demandée, ou réponse à un message suivi (lot RL).
      reloadFollowUps();
      return;
    }
    // Envoi en arrière-plan (lot E1) : la rédaction est déjà fermée.
    if (e.type === "sending") {
      // Sans heure d'envoi (ancienne fenêtre, aperçu) : estimée depuis maintenant.
      if (e.held) announceHeldSend(e.held.sendKey, e.held.until ?? Date.now() + e.held.delay * 1000);
      else notify(t("Envoi en cours…"), undefined, "info");
      return;
    }
    // Envoi annulé pendant son délai (lot W1) : le message est rouvert, sans erreur.
    if (e.type === "sendCancelled") {
      notify(t("Envoi annulé"), t("Le message est rouvert pour le modifier ou l'envoyer plus tard."), "info");
      openComposeWindow(failedInit(e.accountId, e.draft, e.attachments, e.answeredId, e.draftId, ""))
        .then(() => api.clearDraftBackup(e.window))
        .catch(() => {
          // fenêtre non ouverte : la copie de secours reste proposée au prochain démarrage
        });
      return;
    }
    if (e.type === "sendFailed") {
      reopenFailed(e);
      return;
    }
    // Échec définitif gardé par la boîte d'envoi (lot BE2) : repris et rouvert.
    if (e.type === "outboxFailed") {
      takeFailed();
      return;
    }
    // Échec passager (lot BE2) : nouvel essai plus tard, le message attend dans « À envoyer ».
    if (e.type === "sendDeferred") {
      reloadScheduled();
      notify(t("Envoi différé"), t("{error} Nouvel essai {when}.", { error: e.error, when: longDate(e.retryAt) }), "info");
      return;
    }
    if (e.type === "pim") {
      // Invitation ajoutée ou acceptée dans la fenêtre d'un message (lot AG).
      setPimVersion((v) => v + 1);
      return;
    }
    if (e.type === "draft") {
      // Brouillon enregistré depuis une fenêtre de rédaction : « Brouillons » affiché à jour.
      const shown = folderRef.current;
      const role = shown && (isUnified(shown) ? unifiedFolder(shown, foldersRef.current)?.role : foldersRef.current.find((f) => f.id === shown)?.role);
      if (shown && role === "drafts") void reloadMessages(shown);
      // Compteurs de « Brouillons » (par compte et unifié) à jour tout de suite.
      void reloadFolders();
      return;
    }
    // Messages programmés (lot W2) : liste relue ; confirmation à la programmation.
    if (e.type === "scheduled") {
      reloadScheduled();
      if (e.sendAt) notify(t("Message programmé"), t("Envoi prévu {when}.", { when: longDate(e.sendAt) }), "success");
      return;
    }
    if (e.type === "moved") {
      setSelectedIds((ids) => ids.filter((x) => !e.ids.includes(x)));
      const gone = new Set(e.ids);
      setCurrent((m) => (m && gone.has(m.id) ? null : m));
      setSearchResults((list) => (list ? list.filter((m) => !gone.has(m.id)) : list));
    } else if (current && e.ids.includes(current.id)) {
      api.getMessage(current.id).then((m) => setCurrent((cur) => (cur && cur.id === m.id ? m : cur)), () => {});
    }
    refreshPending();
    void reloadFolders();
    if (folderRef.current) void reloadMessages(folderRef.current);
  };
  useEffect(() => onWindowEvent((e) => windowEventRef.current(e)), []);

  // Nouveaux messages signalés en temps réel par un serveur (IMAP IDLE).
  const mailChangedRef = useRef<(e: MailChanged) => void>(() => {});
  mailChangedRef.current = (e: MailChanged) => {
    void reloadFolders();
    const shown = folderRef.current;
    if (shown && (shown === e.folderId || shown === unifiedId("inbox"))) void reloadMessages(shown);
    void runRulesRef.current().then(() => runPrefetch(false));
  };
  useEffect(() => {
    if (!runningInTauri) return;
    const unlisten = listen<MailChanged>("mail-changed", (ev) => mailChangedRef.current(ev.payload));
    return () => {
      unlisten.then((f) => f(), () => {});
    };
  }, []);

  // Brouillons jamais arrivés sur le serveur (hors connexion à la fermeture) : proposés à la reprise.
  useEffect(() => {
    const timer = window.setTimeout(async () => {
      for (const [key, b] of await backups()) {
        const title = b.draft.subject || t("(sans objet)");
        // Avis sans délai : « Rouvrir » ou « Supprimer » le retire (lot RC1 ;
        // il restait affiché jusqu'au prochain démarrage).
        const toastId = `draft-backup-${key}`;
        dispatchToast(
          <Toast>
            <ToastTitle
              action={
                <span className="toast-actions">
                  <Link
                    onClick={() => {
                      dismissToast(toastId);
                      // L'ancienne copie n'est retirée qu'une fois la fenêtre
                      // ouverte : celle-ci écrit aussitôt la sienne puis enregistre
                      // sur le serveur (relecture complète n° 33).
                      void openComposeWindow({
                        key: Date.now(),
                        mode: "draft",
                        accountId: b.accountId,
                        to: b.draft.to.join("; "),
                        cc: b.draft.cc.join("; "),
                        bcc: b.draft.bcc.join("; "),
                        subject: b.draft.subject,
                        html: b.draft.html,
                        inReplyTo: b.draft.inReplyTo,
                        references: b.draft.references,
                        answeredId: null,
                        attachments: [],
                        // Numéro de la session précédente : il désigne peut-être un
                        // autre message maintenant (numéros attribués à chaque
                        // lancement). Un nouveau brouillon est enregistré ; l'ancien,
                        // s'il avait atteint le serveur, reste dans « Brouillons ».
                        draftId: null,
                        plainText: b.draft.plainText,
                        recovered: true,
                      })
                        .then(() => clearBackup(key))
                        .catch(() => {
                          // fenêtre non ouverte : la copie reste proposée au prochain démarrage
                        });
                    }}
                  >
                    {t("Rouvrir")}
                  </Link>
                  <Link
                    onClick={() => {
                      dismissToast(toastId);
                      void clearBackup(key);
                    }}
                  >
                    {t("Supprimer")}
                  </Link>
                </span>
              }
            >
              {t("Brouillon non enregistré retrouvé")}
            </ToastTitle>
            <ToastBody>{t("« {title} » — sans ses pièces jointes.", { title })}</ToastBody>
          </Toast>,
          { intent: "info", timeout: -1, toastId },
        );
      }
    }, 1500);
    return () => window.clearTimeout(timer);
  }, [dispatchToast, dismissToast]);

  const openMessage = selectedIds.length === 1 ? current : null;
  /** Colonne Agenda (lot AG), en dernière colonne de la grille. */
  const agendaColumn = agendaShown ? " minmax(240px, 290px)" : "";

  // Accusé de lecture demandé (lot AR) : bandeau, ou envoi d'office (« Toujours »).
  const currentKeywords = current
    ? ([...messages, ...(searchResults ?? [])].find((m) => m.id === current.id)?.flags.keywords ?? current.flags.keywords)
    : undefined;
  /** Accusés automatiques refusés par le backend (audit S9) : demandés à la place. */
  const [receiptAsked, setReceiptAsked] = useState<ReadonlySet<number>>(new Set());
  const computedReceipt = current
    ? receiptAction(
        current,
        currentKeywords,
        mailSettings.receipts ?? "ask",
        accounts.find((a) => a.id === current.accountId)?.email ?? "",
        folderById.get(current.folderId)?.role,
      )
    : "none";
  const receipt = computedReceipt === "auto" && current && receiptAsked.has(current.id) ? "ask" : computedReceipt;
  /** Désabonnement de la liste (lot DS) : le message est marqué, le bandeau disparaît. */
  const unsubscribeFrom = async (id: number) => {
    try {
      await api.unsubscribe(id);
      patchList((list) => withKeyword(list, [id], UNSUBSCRIBED, true));
      notify(t("Désabonnement demandé"));
    } catch (e) {
      fail(e);
    }
  };
  const unsubscribeWay = current ? unsubscribeOffer(current, currentKeywords, folderById.get(current.folderId)?.role) : null;
  const answerReceipt = async (id: number, send: boolean, automatic = false) => {
    try {
      // Refus noté par le backend (audit S10) : la question n'est plus posée, même
      // si le serveur ne garde pas `$MDNSent`.
      if (send) await api.sendReceipt(id, automatic);
      else await api.dismissReceipt(id);
      patchList((list) => withKeyword(list, [id], MDN_SENT, true));
      if (send && !automatic) notify(t("Accusé de lecture envoyé"));
    } catch (e) {
      // Envoi d'office refusé (expéditeur non authentifié, plafond atteint) : bandeau.
      if (automatic && String(e).includes(RECEIPT_ASK)) setReceiptAsked((s) => new Set(s).add(id));
      else fail(e);
    }
  };
  const autoReceipts = useRef(new Set<number>());
  useEffect(() => {
    if (receipt !== "auto" || !current || autoReceipts.current.has(current.id)) return;
    autoReceipts.current.add(current.id);
    void answerReceipt(current.id, true, true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [receipt, current?.id]);

  return (
    <div className="shell">
      <ReconnectBar
        notify={notify}
        onReconnected={() => {
          void reloadFolders();
          if (folderRef.current) void reloadMessages(folderRef.current);
          window.dispatchEvent(new Event("librix:pim-sync"));
        }}
      />
      <NavRail
        accounts={accounts}
        activeAccountId={isUnified(folderId) ? null : (currentFolder?.accountId ?? null)}
        dark={theme.dark}
        onUnified={showUnified}
        onAccount={showAccount}
        onToggleTheme={() => theme.setMode(theme.dark ? "light" : "dark")}
        onSettings={() => setSettingsOpen(true)}
        onShortcuts={() => setShortcutsOpen(true)}
        view={view}
        onView={openView}
        onSync={syncAll}
        syncing={foldersLoading || syncingList || pimSyncing}
      />
      {view === "calendar" && (
        <main className="main">
          <Suspense fallback={<Loading />}>
            <CalendarView
              key={calendarDay ?? "today"}
              accounts={accounts}
              notify={notify}
              version={pimVersion}
              syncing={pimSyncing}
              onSync={() => syncPim(true)}
              startDay={calendarDay ?? undefined}
            />
          </Suspense>
        </main>
      )}
      {view === "contacts" && (
        <main className="main">
          <Suspense fallback={<Loading />}>
            <ContactsView
              accounts={accounts}
              notify={notify}
              version={pimVersion}
              prefill={contactPrefill}
              onPrefilled={() => setContactPrefill(null)}
              onWrite={(email, name) => {
                if (accounts.length === 0) return;
                openComposeWindow({ ...newDraft(accounts[0].id), to: name && name !== email ? `${name} <${email}>` : email }).catch(fail);
              }}
            />
          </Suspense>
        </main>
      )}
      <main className="main" hidden={view !== "mail"}>
        <div
          className={`panes layout-${layout}${agendaShown ? " with-agenda" : ""}`}
          style={
            layout === "right"
              ? { gridTemplateColumns: `${widths.folder}px 5px minmax(260px, ${widths.list}px) 5px minmax(320px, 1fr)${agendaColumn}` }
              : layout === "bottom"
                ? {
                    gridTemplateColumns: `${widths.folder}px 5px minmax(320px, 1fr)${agendaColumn}`,
                    gridTemplateRows: `minmax(120px, ${listHeight}px) 5px minmax(160px, 1fr)`,
                  }
                : { gridTemplateColumns: `${widths.folder}px 5px minmax(320px, 1fr)${agendaColumn}` }
          }
        >
          <FolderPane
            accounts={focusAccount ? accounts.filter((a) => a.id === focusAccount) : accounts}
            folders={focusAccount ? folders.filter((f) => f.accountId === focusAccount) : folders}
            selectedFolderId={
              showScheduled ? SCHEDULED_ID : showFollowUps ? FOLLOW_UP_ID : activeSearch ? `${SEARCH_PREFIX}${activeSearch}` : folderId
            }
            searches={savedSearches}
            onRenameSearch={renameSavedSearch}
            onDeleteSearch={deleteSavedSearch}
            scheduledCount={scheduled.length}
            followUpCount={followUps.length}
            followUpDue={followUpsDue}
            draggingIds={draggingIds}
            accountErrors={accountErrors}
            loading={foldersLoading}
            unifiedView={unifiedView}
            onUnifiedViewChange={(unified) => {
              setFocusAccount(null);
              changeUnifiedView(unified);
            }}
            onRetry={refreshFolders}
            onAddAccount={() => setSettingsOpen(true)}
            onCompose={startCompose}
            onSelect={(id) => {
              const saved = searchOfEntry(savedSearches, id);
              if (saved) return openSavedSearch(saved);
              setShowScheduled(id === SCHEDULED_ID);
              setShowFollowUps(id === FOLLOW_UP_ID);
              if (id === SCHEDULED_ID || id === FOLLOW_UP_ID) return;
              // Retour au dossier déjà ouvert : la recherche affichée se ferme.
              if (id === folderId) closeSearch();
              setSearch("");
              setFolderId(id);
            }}
            onDropMessages={(target, ids) => {
              setDraggingIds([]);
              void moveTo(target, ids);
            }}
            onCreateFolder={createFolder}
            onDeleteFolder={deleteFolder}
            onRenameFolder={renameFolder}
            onMoveFolder={moveFolder}
            onEmptyFolders={emptyFolders}
            onExportFolder={exportFolder}
            onImportMessages={importMessages}
            offline={offline}
          />
          <div
            className="splitter"
            role="separator"
            aria-orientation="vertical"
            title={t("Glisser pour régler la largeur (double-clic : par défaut)")}
            onMouseDown={startResize("folder")}
            onDoubleClick={() => setWidths((w) => ({ ...w, folder: defaultPaneWidths(rootFontSize(), window.innerWidth).folder }))}
          />
          {showScheduled ? (
            <ScheduledList
              items={scheduled}
              accounts={accounts}
              onEdit={editScheduled}
              onSendNow={sendScheduledNow}
              onDelete={deleteScheduled}
            />
          ) : showFollowUps ? (
            <FollowUpList
              items={followUps}
              accounts={accounts}
              onFollowUp={followUpNow}
              onOpen={(f) => f.sentId !== null && void openMessageWindow(f.sentId, f.subject).catch(fail)}
              onCancel={cancelFollowUp}
            />
          ) : (
          <MessageList
            folder={currentFolder}
            account={currentAccount}
            accounts={accounts}
            messages={listed}
            threads={threads?.info}
            onToggleThread={toggleThread}
            selectedIds={selectedIds}
            loading={syncingList}
            search={search}
            onSearch={(value) => {
              setSearch(value);
              // Recherche modifiée : ce n'est plus la recherche enregistrée.
              setActiveSearch(null);
              window.clearTimeout(searchTimer.current);
              if (value.trim() === "") {
                if (searchResults !== null || searching) closeSearch();
                return;
              }
              // Recherche complète (contenu compris, tous les dossiers) dès que la saisie se pose.
              if (value.trim().length >= 3) {
                searchTimer.current = window.setTimeout(() => runSearch(value), 700);
              }
            }}
            sort={sort}
            onSort={setSort}
            filter={filter}
            onFilter={setFilter}
            onSelectAll={selectAll}
            onSelectWhere={selectWhere}
            onMenuSeen={menuSeen}
            onMenuFlag={menuFlag}
            onSelect={select}
            onOpen={(m) => {
              const isDraft = folderById.get(m.folderId)?.role === "drafts";
              if (isDraft) openDraftWindow(m.id, m.subject).catch(fail);
              else openMessageWindow(m.id, m.subject).catch(fail);
            }}
            onSearchSubmit={runSearch}
            searchMode={
              searchResults !== null || searching
                ? { query: searchQuery, searching, more: searchNext !== null, withoutBody: searchWithoutBody }
                : null
            }
            onEndReached={searchResults !== null && searchNext !== null ? () => void loadMoreResults() : undefined}
            onCloseSearch={closeSearch}
            savedSearchName={savedSearches.find((s) => s.id === activeSearch)?.name}
            onSaveSearch={activeSearch === null && searchResults !== null && !searching ? saveCurrentSearch : undefined}
            folderLabel={(id) => {
              const f = folderById.get(id);
              const a = accounts.find((x) => x.id === f?.accountId);
              return f ? (accounts.length > 1 ? `${f.name} · ${a?.name ?? ""}` : f.name) : "";
            }}
            onDragStart={startDrag}
            onDragEnd={() => setDraggingIds([])}
            onQuickSeen={quickSeen}
            onQuickFlag={quickFlag}
            onQuickDelete={quickDelete}
            onMenuDelete={menuDelete}
            onMenuJunk={menuJunk}
            junkShown={(m) => selectionWith(m).every(inJunk)}
            movePanel={movePanel}
            labelPanel={labelPanel}
            laterPanel={laterPanel}
            followUpPanel={followUpPanel}
            followable={followable}
            labelViews={labelViews}
            onMenuRestore={menuRestore}
            restorable={(m) => inTrash(m.id)}
            onCreateRule={createRule}
            onExport={exportMessages}
          />
          )}
          {layout !== "hidden" && (
          <div
            className={layout === "bottom" ? "splitter splitter-rows" : "splitter"}
            role="separator"
            aria-orientation={layout === "bottom" ? "horizontal" : "vertical"}
            title={
              layout === "bottom"
                ? t("Glisser pour régler la hauteur (double-clic : par défaut)")
                : t("Glisser pour régler la largeur (double-clic : par défaut)")
            }
            onMouseDown={startResize(layout === "bottom" ? "height" : "list")}
            onDoubleClick={() =>
              layout === "bottom" ? setListHeight(320) : setWidths((w) => ({ ...w, list: defaultPaneWidths(rootFontSize(), window.innerWidth).list }))
            }
          />
          )}
          {layout !== "hidden" && (
          <ReadingPane
              thread={
                threadMessages && (
                  <ConversationStrip
                    messages={threadMessages.messages}
                    sentIds={threadMessages.sentIds}
                    shownId={shownId}
                    onPick={(id) => setPickedInThread(id === single ? null : id)}
                  />
                )
              }
              message={current}
              labels={
                current && (
                  <LabelChips
                    keywords={[...messages, ...(searchResults ?? [])].find((m) => m.id === current.id)?.flags.keywords ?? current.flags.keywords}
                    views={labelViews}
                  />
                )
              }
              receipt={
                current &&
                receipt === "ask" && (
                  <ReceiptBar
                    key={current.id}
                    to={current.receiptTo ?? ""}
                    check={current.receiptCheck}
                    onAnswer={(send) => answerReceipt(current.id, send)}
                  />
                )
              }
              junk={
                current &&
                current.flags.keywords.some((k) => k.toLowerCase() === "$librixjunk") && (
                  <div className="signature-bar signature-warning" role="status">
                    <div className="signature-line">
                      <Icon name="junk" />
                      <span className="signature-text">
                        {t("Classé indésirable par Librix Mail, d'après les messages que vous avez signalés.")}
                      </span>
                      <Button size="small" onClick={() => reportJunkIds([current.id])}>
                        {t("Ce n'est pas un indésirable")}
                      </Button>
                    </div>
                  </div>
                )
              }
              unsubscribe={
                current &&
                unsubscribeWay && (
                  <UnsubscribeBar
                    key={current.id}
                    way={unsubscribeWay}
                    to={current.unsubscribeTo ?? ""}
                    onConfirm={() => unsubscribeFrom(current.id)}
                  />
                )
              }
              loading={loadingMessage && !current}
              selectionCount={selectedIds.length}
              dark={theme.dark}
              toolbar={
                <ActionBar
                  accounts={accounts}
                  folders={folders}
                  canReply={openMessage !== null}
                  selectionCount={selectedIds.length}
                  allSeen={allSeen}
                  allFlagged={allFlagged}
                  onReply={startReply}
                  onArchive={() => moveToRole("archive", t("Archive"))}
                  onDelete={() => deleteIds(actionIds)}
                  onJunk={() => reportJunkIds(actionIds)}
                  allJunk={selectedIds.length > 0 && selectedIds.every(inJunk)}
                  onRestore={selectedIds.length > 0 && selectedIds.every(inTrash) ? () => restoreIds(actionIds) : undefined}
                  onMove={(id) => moveTo(id, actionIds)}
                  onToggleSeen={toggleSeen}
                  onToggleFlag={toggleFlag}
                  labelMenu={
                    <LabelMenuList
                      views={labelViews}
                      state={(key) => labelState(keywordsOf(actionIds), key)}
                      onToggle={(key, on) => void setLabel(actionIds, key, on)}
                      onClear={() => void clearLabels(actionIds)}
                    />
                  }
                  laterMenu={<LaterMenuList onPick={(at) => void snoozeIds(actionIds, at)} onChoose={() => chooseLater(actionIds)} />}
                  agendaShown={agendaShown}
                  onToggleAgenda={toggleAgenda}
                  onPopOut={
                    openMessage
                      ? () =>
                          folderById.get(openMessage.folderId)?.role === "drafts"
                            ? openDraftWindow(openMessage.id, openMessage.subject)
                            : openMessageWindow(openMessage.id, openMessage.subject)
                      : undefined
                  }
                />
              }
              onOpenAttachment={openAttachment}
              onPreviewAttachment={previewAttachment}
              onSaveAttachments={saveAttachments}
              onShowImages={showImages}
              imagesTrust={current ? imagesTrust(current, mailSettings.imagesTrusted, folderById.get(current.folderId)?.role) : "none"}
              onTrustSender={trustSender}
              onCheckSignature={checkSignature}
              onAddContact={(p) => {
                setContactPrefill({ name: p.name, email: p.email, nonce: Date.now() });
                openView("contacts");
              }}
              onAddInvitation={async (m, a) => {
                try {
                  const { done, title } = await applyInvitation(m, a);
                  notify(done, title);
                  setPimVersion((v) => v + 1);
                } catch (e) {
                  notify(t("Agenda non modifié"), String(e), "error");
                }
              }}
              onAnswerInvitation={async (m, a, answer, send, asAccount) => {
                try {
                  const { done, title } = await answerInvitation(m, a, answer, send, asAccount);
                  notify(done, title);
                  setPimVersion((v) => v + 1);
                } catch (e) {
                  notify(t("Réponse non envoyée"), String(e), "error");
                }
              }}
            />
          )}
          {agendaShown && (
            <AgendaColumn
              accounts={accounts}
              version={pimVersion}
              notify={notify}
              onOpenDay={openCalendarDay}
              onClose={toggleAgenda}
            />
          )}
        </div>
      </main>
      <StatusBar
        offline={offline}
        syncing={foldersLoading || syncingList}
        offlinePending={offlinePending}
        pendingActions={pendingActions}
        note={
          !moveNote
            ? undefined
            : moveNote.where === ""
              ? moveNote.n > 1
                ? t("{n} éléments supprimés", { n: moveNote.n })
                : t("{n} élément supprimé", { n: moveNote.n })
              : moveNote.n > 1
                ? t("{n} éléments déplacés vers {where}", { n: moveNote.n, where: moveNote.where })
                : t("{n} élément déplacé vers {where}", { n: moveNote.n, where: moveNote.where })
        }
        accountCount={accounts.length}
        accountName={(id) => accounts.find((a) => a.id === id)?.name}
      />
      {(settingsOpen || settingsLoaded) && (
        <Suspense fallback={null}>
          <SettingsDialog
            themeMode={theme.mode}
            onThemeMode={theme.setMode}
            themeName={theme.name}
            onThemeName={theme.setName}
            open={settingsOpen}
            ruleDraft={ruleDraft}
            onClose={() => {
              setSettingsOpen(false);
              setRuleDraft(null);
            }}
            accounts={accounts}
            onChanged={reloadAll}
            notify={notify}
          />
        </Suspense>
      )}
      {dialog}
      {update.found && <UpdateDialog found={update.found} onLater={update.later} onSkip={update.skip} />}
      {shortcutsOpen && <ShortcutsDialog onClose={() => setShortcutsOpen(false)} />}
      {paletteOpen && <CommandPalette commands={paletteCommands()} onClose={() => setPaletteOpen(false)} />}
      <Toaster toasterId={toasterId} position="bottom-end" />
    </div>
  );
}
