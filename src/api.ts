import { invoke } from "@tauri-apps/api/core";
import type { Absence, AbsenceMode, AbsenceState, Account, AccountConfig, AttachmentInput, FollowUp, CalEvent, CipherChoice, Contact, CorrespondentInfo, Detected, Draft, DraftContent, FlushReport, FolderConversations, FolderListing, FolderRole, ImportReport, Invitation, InvitationAnswer, Message, MessageSummary, MoveReport, NewVersion, PimCollection, PimSyncReport, PrefetchReport, RecipientCheck, RestoreReport, SavedAttachments, ReturnedMessage, SavedDraft, ScheduledItem, JunkReport, JunkSensitivity, JunkSortReport, JunkStatus, JunkUndo, LocalSearch, McpStatus, OAuthStatus, SearchCursor, SearchReport, Security, SigningAccount, SmimeIdentity, Suggestion, Task, TestReport, UpdateChannel } from "./types";
import type { ListSync } from "./lists";
import type { FailedSend } from "./windows";
import type * as Mock from "./mock";

/**
 * Maquette de l'aperçu navigateur, chargée à sa première utilisation (audit
 * P7) : dans Tauri, elle n'est jamais appelée, donc jamais téléchargée.
 * `mock.f(…)` rend la promesse de `f` une fois le module chargé.
 */
type LazyMock = {
  [K in keyof typeof Mock as (typeof Mock)[K] extends (...args: never[]) => unknown ? K : never]: (typeof Mock)[K] extends (
    ...args: infer A
  ) => infer R
    ? (...args: A) => Promise<Awaited<R>>
    : never;
};
let mockModule: Promise<typeof Mock> | undefined;
const loadMock = (): Promise<typeof Mock> => (mockModule ??= import("./mock"));
const mock = new Proxy({} as LazyMock, {
  get:
    (_, name: string) =>
    (...args: unknown[]) =>
      loadMock().then((m) => (m as unknown as Record<string, (...a: unknown[]) => unknown>)[name](...args)),
});
/** Refus d'une commande réservée à l'application, dans l'aperçu navigateur. */
const desktopOnly = (): Promise<never> => loadMock().then((m) => Promise.reject(new m.MockError(m.desktopOnly)));

/**
 * Dans la fenêtre Tauri, on appelle le backend Rust.
 * Dans un navigateur (`npm run dev` seul), on utilise une maquette JS :
 * pratique pour travailler l'interface sans recompiler le Rust.
 */
const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
// Aperçu navigateur : chargée dès le départ, pour qu'une action de
// l'utilisateur (ouvrir une rédaction) n'attende pas son téléchargement et
// garde le droit d'ouvrir une fenêtre.
if (!inTauri) void loadMock();

/** Rendez-vous, tâche ou contact changé dans cette fenêtre (lot AG). */
export const PIM_CHANGED = "librix:pim-changed";

/** Signale le changement une fois l'écriture réussie : la fenêtre relit ce qui l'affiche. */
function pimChanged<T>(p: Promise<T>): Promise<T> {
  return p.then((value) => {
    window.dispatchEvent(new Event(PIM_CHANGED));
    return value;
  });
}

/**
 * Ce qu'ouvre un clic sur une notification du bureau (lot IF7b) : donné au
 * backend avec la notification, rendu tel quel dans l'événement
 * `notification-opened`.
 */
export type NotificationTarget =
  | { kind: "message"; id: number; folder: string }
  | { kind: "inbox"; account: string }
  | { kind: "day"; day: number }
  | { kind: "window" };

/** Événement du backend : clic sur une notification du bureau. */
export const NOTIFICATION_OPENED = "notification-opened";

/** Profondeur d'une synchronisation (lot VS4) : tout relire, ou seulement ce qui a changé. */
export type SyncDepth = "full" | "ifChanged";

export const api = {
  listAccounts: (): Promise<Account[]> =>
    inTauri ? invoke("list_accounts") : mock.listAccounts(),

  /** Arborescence en cache : immédiat, même hors ligne. */
  listFolders: (): Promise<FolderListing> =>
    inTauri ? invoke("list_folders") : mock.listFolders(),

  /** Relit les dossiers sur les serveurs ; erreurs de connexion données par compte. */
  syncFolders: (): Promise<FolderListing> =>
    inTauri ? invoke("sync_folders") : mock.listFolders(),

  /** Messages en cache : immédiat, même hors ligne. */
  folderConversations: (folderId: string): Promise<FolderConversations> =>
    inTauri ? invoke("folder_conversations", { folderId }) : mock.folderConversations(folderId),
  listMessages: (folderId: string): Promise<MessageSummary[]> =>
    inTauri ? invoke("list_messages", { folderId }) : mock.listMessages(folderId),

  /** Synchronise le dossier avec son serveur et renvoie la liste à jour. */
  syncMessages: (folderId: string): Promise<MessageSummary[]> =>
    inTauri ? invoke("sync_messages", { folderId }) : mock.listMessages(folderId),

  /** Plusieurs dossiers d'un coup (vue unifiée) : comptes synchronisés en parallèle. */
  syncMessagesMany: (folderIds: string[]): Promise<{ folderId: string; messages: MessageSummary[]; error: string | null }[]> =>
    inTauri
      ? invoke("sync_messages_many", { folderIds })
      : Promise.all(folderIds.map(async (folderId) => ({ folderId, messages: await mock.listMessages(folderId), error: null }))),

  /**
   * Comme `syncMessagesMany`, sans renvoyer une liste inchangée depuis la
   * version `known` (audit P1) : `messages` vaut alors `null`. `depth`
   * (lot VS4) : `"ifChanged"` ne relit un dossier que si son empreinte
   * `STATUS` a changé depuis sa dernière relecture complète.
   */
  syncChangedLists: (folderIds: string[], known: (number | null)[], depth: SyncDepth = "full"): Promise<ListSync[]> =>
    inTauri
      ? invoke("sync_messages_many", { folderIds, known, depth })
      : Promise.all(
          folderIds.map(async (folderId) => ({ folderId, messages: await mock.listMessages(folderId), revision: 0, uidValidity: 1, error: null })),
        ),

  /** Comme `syncChangedLists`, depuis le cache seul : dossiers tout juste synchronisés (lot RC2). */
  cachedChangedLists: (folderIds: string[], known: (number | null)[]): Promise<ListSync[]> =>
    inTauri
      ? invoke("cached_lists", { folderIds, known })
      : Promise.all(
          folderIds.map(async (folderId) => ({ folderId, messages: await mock.listMessages(folderId), revision: 0, uidValidity: 1, error: null })),
        ),

  getMessage: (id: number): Promise<Message> =>
    inTauri ? invoke("get_message", { id }) : mock.getMessage(id),

  /** Corps nettoyé et texte d'un corps rendu par `getMessage` (audit P7). */
  bodyViews: (html: string): Promise<{ simple: string; text: string }> =>
    inTauri ? invoke("body_views", { html }) : mock.bodyViews(html),

  setSeen: (ids: number[], seen: boolean): Promise<void> =>
    inTauri ? invoke("set_seen", { ids, seen }) : mock.setSeen(ids, seen),

  setFlagged: (ids: number[], flagged: boolean): Promise<void> =>
    inTauri ? invoke("set_flagged", { ids, flagged }) : mock.setFlagged(ids, flagged),

  /** Envoie l'accusé de lecture demandé par un message (lot AR) ; `automatic` : réglage « Toujours ». */
  sendReceipt: (id: number, automatic: boolean): Promise<void> =>
    inTauri ? invoke("send_receipt", { id, automatic }) : mock.sendReceipt(id),

  /** Accusé refusé (« Ignorer »), noté pour ne plus être demandé (audit S10). */
  dismissReceipt: (id: number): Promise<void> =>
    inTauri ? invoke("dismiss_receipt", { id }) : mock.sendReceipt(id),
  /** Désabonnement de la liste qui a envoyé le message (lot DS). */
  unsubscribe: (id: number): Promise<void> => (inTauri ? invoke("unsubscribe", { id }) : mock.unsubscribe(id)),

  /** Pose ou retire une étiquette, par son mot-clé IMAP (lot ET). */
  setLabel: (ids: number[], keyword: string, on: boolean): Promise<void> =>
    inTauri ? invoke("set_label", { ids, keyword, on }) : mock.setLabel(ids, keyword, on),

  moveMessages: (ids: number[], targetFolderId: string): Promise<MoveReport> =>
    inTauri
      ? invoke("move_messages", { ids, targetFolderId })
      : mock.moveMessages(ids, targetFolderId),

  /** « Signaler comme indésirable » (`junk`) ou « Ce n'est pas un indésirable » (lot SP1). */
  reportJunk: (ids: number[], junk: boolean): Promise<JunkReport> =>
    inTauri ? invoke("report_junk", { ids, junk }) : mock.reportJunk(ids, junk),

  /** « Annuler » un signalement : oublié par le filtre, messages rendus d'où ils venaient (lot SP1). */
  undoJunk: (undo: JunkUndo[]): Promise<MoveReport> => (inTauri ? invoke("undo_junk", { undo }) : mock.undoJunk(undo)),

  /** État du filtre des indésirables (lot SP2). */
  junkStatus: (): Promise<JunkStatus> => (inTauri ? invoke("junk_status") : mock.junkStatus()),

  /** « Oublier l'apprentissage » (lot SP2). */
  junkForget: (): Promise<JunkStatus> => (inTauri ? invoke("junk_forget") : mock.junkForget()),
  /** Accès des assistants IA par MCP (lot MCP1) : état, puis réglage (rend le nouvel état). */
  mcpStatus: (): Promise<McpStatus> => (inTauri ? invoke("mcp_status") : mock.mcpStatus()),
  mcpSet: (enabled: boolean, accounts: string[], drafts: boolean): Promise<McpStatus> =>
    inTauri ? invoke("mcp_set", { enabled, accounts, drafts }) : mock.mcpStatus(),

  /** « Apprendre de mes dossiers » (lot SP2) : indésirables déjà rangés et messages lus de la réception. */
  junkBootstrap: (): Promise<JunkStatus> => (inTauri ? invoke("junk_bootstrap") : mock.junkBootstrap()),

  /** Tri automatique des nouveaux messages, après les règles (lot SP3). */
  junkSort: (ids: number[], sensitivity: JunkSensitivity, excluded: string[]): Promise<JunkSortReport> =>
    inTauri ? invoke("junk_sort", { ids, sensitivity, excluded }) : mock.junkSort(ids, sensitivity, excluded),

  moveToRole: (ids: number[], role: FolderRole): Promise<MoveReport> =>
    inTauri ? invoke("move_to_role", { ids, role }) : mock.moveToRole(ids, role),

  /** Une étape du téléchargement hors connexion ; `resync` : resynchroniser les dossiers. */
  prefetchStep: (resync: boolean): Promise<PrefetchReport> =>
    inTauri ? invoke("prefetch_step", { resync }) : Promise.resolve({ fetched: 0, remaining: 0, done: true }),

  /** Télécharge et mémorise les images distantes du message ; renvoie le message à jour. */
  showImages: (id: number): Promise<Message> =>
    inTauri ? invoke("show_images", { id }) : mock.showImages(id),

  /** Signature S/MIME examinée de nouveau (lot D1) ; renvoie le message à jour. */
  checkSignature: (id: number): Promise<Message> =>
    inTauri ? invoke("check_signature", { id }) : desktopOnly(),

  /** Certificat de signature S/MIME d'un compte (lot D2), ou `null`. */
  smimeIdentity: (accountId: string): Promise<SmimeIdentity | null> =>
    inTauri ? invoke("smime_identity", { accountId }) : Promise.resolve(null),
  /** Importe un fichier PKCS #12 (`.p12`, `.pfx`), donné en base64. */
  smimeImport: (accountId: string, data: string, password: string): Promise<SmimeIdentity> =>
    inTauri ? invoke("smime_import", { accountId, data, password }) : desktopOnly(),
  smimeRemove: (accountId: string): Promise<void> =>
    inTauri ? invoke("smime_remove", { accountId }) : desktopOnly(),
  smimeSignByDefault: (accountId: string, on: boolean): Promise<void> =>
    inTauri ? invoke("smime_sign_by_default", { accountId, on }) : desktopOnly(),
  /** Comptes qui peuvent signer (fenêtre de rédaction). */
  smimeSigners: (): Promise<SigningAccount[]> => (inTauri ? invoke("smime_signers") : Promise.resolve([])),
  /** Adresses sans certificat pour leur écrire chiffré (lot D3b). */
  smimeMissing: (addresses: string[]): Promise<RecipientCheck> =>
    inTauri ? invoke("smime_missing", { addresses }) : Promise.resolve({ missing: addresses, unverified: [] }),
  /** Certificats des correspondants (lot D3b). */
  smimeCorrespondents: (): Promise<CorrespondentInfo[]> => (inTauri ? invoke("smime_correspondents") : Promise.resolve([])),
  smimeForgetCorrespondent: (address: string): Promise<void> =>
    inTauri ? invoke("smime_forget_correspondent", { address }) : desktopOnly(),
  /** Chiffrement des messages à un correspondant (lot GC). */
  smimeSetCipher: (address: string, cipher: CipherChoice): Promise<void> =>
    inTauri ? invoke("smime_set_cipher", { address, cipher }) : desktopOnly(),

  /** Nouveau dossier (sous `parentId` s'il est donné) ; renvoie l'arborescence à jour. */
  createFolder: (accountId: string, parentId: string | null, name: string): Promise<FolderListing> =>
    inTauri ? invoke("create_folder", { accountId, parentId, name }) : mock.createFolder(accountId, parentId, name),

  /** Renomme un dossier personnel ; renvoie l'arborescence à jour. */
  renameFolder: (folderId: string, name: string): Promise<FolderListing> =>
    inTauri ? invoke("rename_folder", { folderId, name }) : desktopOnly(),

  /** Déplace un dossier personnel sous `parentId` (même compte), ou au premier niveau (`null`). */
  moveFolder: (folderId: string, parentId: string | null): Promise<FolderListing> =>
    inTauri ? invoke("move_folder", { folderId, parentId }) : desktopOnly(),

  deleteFolder: (folderId: string): Promise<FolderListing> =>
    inTauri ? invoke("delete_folder", { folderId }) : desktopOnly(),

  /** Enregistre des messages en `.eml` dans Téléchargements ; chemins écrits (lot E8a). */
  exportEml: (ids: number[]): Promise<string[]> => (inTauri ? invoke("export_eml", { ids }) : desktopOnly()),

  /** Enregistre tout un dossier en `.mbox` dans Téléchargements (lot E8a). */
  exportMbox: (folderId: string): Promise<{ path: string; count: number }> =>
    inTauri ? invoke("export_mbox", { folderId }) : desktopOnly(),

  /**
   * Dépose dans un dossier les messages d'un `.eml` ou d'un `.mbox` (lot E8a),
   * envoyés en octets (audit P7) ; le dossier passe dans un en-tête.
   */
  importMessages: (folderId: string, data: Uint8Array): Promise<ImportReport> =>
    inTauri
      ? invoke("import_messages", data, { headers: { "X-Librix-Folder": encodeURIComponent(folderId) } })
      : desktopOnly(),

  /** Enregistre un agenda (.ics) ou un carnet (.vcf) dans Téléchargements (lot E8b). */
  exportPim: (collection: string): Promise<{ path: string; count: number }> =>
    inTauri ? invoke("export_pim", { collection }) : desktopOnly(),

  /** Importe un fichier .ics dans un agenda, ou .vcf dans un carnet (lot E8b). */
  importPim: (collection: string, content: string): Promise<ImportReport> =>
    inTauri ? invoke("import_pim", { collection, content }) : desktopOnly(),

  /** Vide définitivement la corbeille ou le courrier indésirable ; nombre de messages supprimés. */
  emptyFolder: (folderId: string): Promise<number> =>
    inTauri ? invoke("empty_folder", { folderId }) : desktopOnly(),

  /** Remet des messages d'« Éléments supprimés » dans leur dossier d'origine (sinon la boîte de réception). */
  restoreMessages: (ids: number[]): Promise<RestoreReport> =>
    inTauri ? invoke("restore_messages", { ids }) : mock.restoreMessages(ids),

  /** Supprime définitivement des messages de la corbeille ou du courrier indésirable ; nombre supprimé. */
  deleteForever: (ids: number[]): Promise<number> =>
    inTauri ? invoke("delete_forever", { ids }) : desktopOnly(),

  /**
   * Envoi en arrière-plan (lot E1) : rend la main une fois le message vérifié ;
   * le résultat arrive à la fenêtre principale (événements `sent` ou `sendFailed`).
   * `draftId` : brouillon à supprimer après l'envoi ; `delay` : secondes pendant
   * lesquelles l'envoi peut être annulé (`cancelSend`, lot W1). Rend l'heure
   * d'envoi réelle d'un message retenu (ms Unix), sinon `null`.
   */
  sendMessage: (
    accountId: string,
    draft: Draft,
    answeredId: number | null,
    attachments: AttachmentInput[],
    draftId: number | null = null,
    delay = 0,
  ): Promise<number | null> =>
    inTauri
      ? invoke("send_message", { accountId, draft, answeredId, attachments, draftId, delay })
      : mock.sendMessage(accountId, draft, answeredId, attachments, draftId, delay).then(() => null),

  /**
   * Programme un message pour `sendAt` (secondes Unix, lot W2) ; refusé pour un
   * message à chiffrer. Rend son numéro dans « À envoyer ».
   */
  scheduleSend: (
    accountId: string,
    draft: Draft,
    answeredId: number | null,
    attachments: AttachmentInput[],
    sendAt: number,
  ): Promise<number> =>
    inTauri
      ? invoke("schedule_send", { accountId, draft, answeredId, attachments, sendAt })
      : mock.scheduleSend(accountId, draft, answeredId, attachments, sendAt),

  /** Messages programmés, du plus proche au plus lointain (lot W2). */
  scheduledList: (): Promise<ScheduledItem[]> => (inTauri ? invoke("scheduled_list") : mock.scheduledList()),
  /** Envois en échec définitif (lot BE2), retirés de la boîte d'envoi pour être rendus à la rédaction. */
  takeFailedSends: (): Promise<FailedSend[]> => (inTauri ? invoke("take_failed_sends") : Promise.resolve([])),
  /** Réseau revenu (lot BE2) : les nouveaux essais partent tout de suite. */
  retrySendsNow: (): Promise<void> => (inTauri ? invoke("retry_sends_now") : Promise.resolve()),

  /** Retire un message programmé et le rend (pour le modifier) ; `null` s'il est déjà parti. */
  unschedule: (id: number): Promise<ReturnedMessage | null> =>
    inTauri ? invoke("unschedule", { id }) : mock.unschedule(id),

  /** Envoie tout de suite un message programmé ; `false` s'il est déjà parti. */
  sendScheduledNow: (id: number): Promise<boolean> =>
    inTauri ? invoke("send_scheduled_now", { id }) : mock.sendScheduledNow(id),

  /** Annule un envoi encore retenu par son délai (lot W1) ; `false` s'il est déjà parti. */
  cancelSend: (sendKey: string): Promise<boolean> =>
    inTauri ? invoke("cancel_send", { sendKey }) : mock.cancelSend(sendKey),

  /** Enregistre le brouillon dans « Brouillons » (remplace `replace`). */
  saveDraft: (
    accountId: string,
    draft: Draft,
    attachments: AttachmentInput[],
    replace: number | null,
    /** Brouillon chiffré remplacé en clair : seulement si l'utilisateur a désactivé « Chiffrer » (audit S4). */
    allowPlain = false,
  ): Promise<SavedDraft> =>
    inTauri
      ? invoke("save_draft", { accountId, draft, attachments, replace, allowPlain })
      : mock.saveDraft(accountId, draft, replace),

  discardDraft: (id: number): Promise<void> =>
    inTauri ? invoke("discard_draft", { id }) : mock.discardDraft(id),

  openDraft: (id: number): Promise<DraftContent> =>
    inTauri ? invoke("open_draft", { id }) : mock.openDraft(id),

  /** Recherche immédiate dans le cache (hors connexion aussi), par pages : la suivante après `after` (lot VT3). */
  searchLocal: (query: string, after: SearchCursor | null = null): Promise<LocalSearch> =>
    inTauri ? invoke("search_local", { query, after }) : mock.searchPage(query, after),

  /** Recherche sur les serveurs, dans tous les dossiers de tous les comptes. */
  searchMessages: (query: string): Promise<SearchReport> =>
    inTauri ? invoke("search_messages", { query }) : mock.searchServer(query),

  /** Rejoue les actions faites hors connexion et reprend les déplacements interrompus. */
  flushPending: (): Promise<FlushReport> =>
    inTauri ? invoke("flush_pending") : Promise.resolve({ done: 0, remaining: 0 }),

  // ------------------------------------------------------------ contacts et agenda

  /** Relit carnets et agendas sur les serveurs (CardDAV/CalDAV). */
  pimSync: (): Promise<PimSyncReport> =>
    inTauri ? invoke("pim_sync") : Promise.resolve({ contacts: 0, events: 0, errors: [] }),

  /** Mot de passe du compte envoyé ou non au site d'agenda trouvé (audit S17). */
  answerDavSite: (accountId: string, site: string, accept: boolean): Promise<void> =>
    inTauri ? invoke("answer_dav_site", { accountId, site, accept }) : Promise.resolve(),

  pimCollections: (): Promise<PimCollection[]> =>
    inTauri ? invoke("pim_collections") : mock.pimCollections(),

  contacts: (): Promise<Contact[]> => (inTauri ? invoke("contacts_list") : mock.contacts()),

  saveContact: (contact: Contact, collection: string): Promise<Contact> =>
    pimChanged(inTauri ? invoke("contact_save", { contact, collection }) : mock.saveContact(contact, collection)),

  events: (): Promise<CalEvent[]> => (inTauri ? invoke("events_list") : mock.events()),

  /** Tâches de tous les agendas (lot TA). */
  tasks: (): Promise<Task[]> => (inTauri ? invoke("tasks_list") : mock.tasks()),

  /** Crée ou modifie une tâche ; la suppression passe par `pimDelete`. */
  saveTask: (task: Task, collection: string): Promise<Task> =>
    pimChanged(inTauri ? invoke("task_save", { task, collection }) : mock.saveTask(task, collection)),

  saveEvent: (event: CalEvent, collection: string, raw: string | null = null): Promise<CalEvent> =>
    pimChanged(inTauri ? invoke("event_save", { event, collection, raw }) : mock.saveEvent(event, collection)),

  /** Supprime un contact, ou un rendez-vous (toute la série). */
  pimDelete: (id: string): Promise<void> => pimChanged(inTauri ? invoke("pim_delete", { id }) : mock.pimDelete(id)),

  /** Adresses proposées pendant la saisie d'un destinataire. */
  suggestAddresses: (query: string): Promise<Suggestion[]> =>
    inTauri ? invoke("address_suggest", { query }) : mock.suggest(query),

  /** Ne plus proposer une adresse collectée (lot J13) ; un contact reste proposé. */
  forgetAddress: (email: string): Promise<void> =>
    inTauri ? invoke("forget_address", { email }) : mock.forgetAddress(email),

  /** Rendez-vous d'une invitation reçue (pièce jointe .ics). */
  readInvitation: (id: number, index: number, accountId?: string): Promise<Invitation> =>
    inTauri ? invoke("read_invitation", { id, index, accountId: accountId ?? null }) : desktopOnly(),

  /**
   * Réponse à une invitation (lot H1) : `send` l'envoie à l'organisateur.
   * Rend l'invitation où la ligne du compte porte la réponse, pour l'agenda.
   */
  answerInvitation: (
    id: number,
    index: number,
    accountId: string,
    answer: InvitationAnswer,
    send: boolean,
    when: string,
    asAccount?: string,
  ): Promise<{ raw: string }> =>
    inTauri
      ? invoke("answer_invitation", { id, index, accountId, reply: { answer, send, when, asAccount: asAccount ?? null } })
      : desktopOnly(),

  /** Source d'un rendez-vous ou d'un contact, telle que le serveur l'a donnée. */
  pimSource: (id: string): Promise<string> => (inTauri ? invoke("pim_source", { id }) : Promise.resolve("")),

  /**
   * Réponse à une invitation déposée dans l'agenda (lot H1b) ; `id` : le
   * rendez-vous en cache ; `asAccount` : compte invité qui répond.
   */
  answerEvent: (id: string, answer: InvitationAnswer, send: boolean, when: string, asAccount?: string): Promise<void> =>
    pimChanged(inTauri ? invoke("answer_event", { id, reply: { answer, send, when, asAccount: asAccount ?? null } }) : desktopOnly()),

  /** Messages concernés par des actions en attente du réseau. */
  pendingCount: (): Promise<number> => (inTauri ? invoke("pending_count") : Promise.resolve(0)),

  /** Réponse automatique d'absence du compte (lot AB), lue sur son serveur. */
  absenceGet: (accountId: string): Promise<AbsenceState> =>
    inTauri ? invoke("absence_get", { accountId }) : mock.absenceGet(accountId),

  /** Met en route, modifie ou arrête l'absence du compte (lot AB). */
  absenceSet: (accountId: string, absence: Absence, mode: AbsenceMode): Promise<AbsenceState> =>
    inTauri ? invoke("absence_set", { accountId, absence, mode }) : mock.absenceSet(accountId, absence, mode),

  /** Répond aux nouveaux messages des comptes dont l'absence est répondue par Librix Mail (lot AC). */
  absenceAnswer: (ids: number[]): Promise<number> => (inTauri ? invoke("absence_answer", { ids }) : Promise.resolve(0)),

  /** Relances en cours (lot RL) ; celles qui ont reçu une réponse sont retirées par le backend. */
  followUps: (): Promise<FollowUp[]> => (inTauri ? invoke("follow_ups") : mock.followUps()),

  /** « Me prévenir si pas de réponse » sur des messages envoyés (lot RL) ; `null` : ne plus suivre. */
  followUpSet: (ids: number[], due: number | null): Promise<void> =>
    inTauri ? invoke("follow_up_set", { ids, due }) : mock.followUpSet(ids, due),

  /** Ne plus suivre un message envoyé (lot RL). */
  followUpCancel: (accountId: string, messageId: string): Promise<void> =>
    inTauri ? invoke("follow_up_cancel", { accountId, messageId }) : mock.followUpCancel(accountId, messageId),

  /** Ouvre la pièce jointe avec l'application par défaut du système. */
  openAttachment: (id: number, index: number): Promise<string> =>
    inTauri ? invoke("open_attachment", { id, index }) : desktopOnly(),

  /**
   * Octets d'une image ou d'un PDF joints, pour la fenêtre d'aperçu (lot AP) :
   * le backend ne les donne qu'à la fenêtre ouverte pour cette pièce jointe.
   */
  previewAttachment: (id: number, index: number): Promise<ArrayBuffer> =>
    inTauri ? invoke<ArrayBuffer>("preview_attachment", { id, index }) : mock.previewAttachment(id, index),

  /**
   * « Enregistrer sous… » : une pièce jointe, nom et dossier choisis dans la
   * boîte du système ; plusieurs, dossier choisi. `null` : boîte fermée sans choix.
   */
  saveAttachments: (id: number, indexes: number[]): Promise<SavedAttachments | null> =>
    inTauri ? invoke("save_attachment", { id, indexes }) : desktopOnly(),

  /** Connexion Outlook.com dans le navigateur ; se termine au retour (5 min au plus). */
  oauthSignIn: (email: string, clientId: string): Promise<{ calendar: boolean }> =>
    inTauri ? invoke("oauth_sign_in", { email, clientId }) : desktopOnly(),

  /**
   * Sauvegarde chiffrée de la configuration ; renvoie le chemin du fichier et
   * les comptes dont le mot de passe manque (absent de la sauvegarde).
   */
  exportBackup: (password: string, settings: string): Promise<{ path: string; missing: string[] }> =>
    inTauri ? invoke("export_backup", { password, settings }) : desktopOnly(),
  inspectBackup: (content: string, password: string): Promise<BackupInfo> =>
    inTauri ? invoke("inspect_backup", { content, password }) : desktopOnly(),
  /** Remplace la configuration ; renvoie les réglages de l'interface à remettre en place. */
  importBackup: (content: string, password: string): Promise<string> =>
    inTauri ? invoke("import_backup", { content, password }) : desktopOnly(),
  restartApp: (): Promise<void> => (inTauri ? invoke("restart_app") : Promise.resolve(window.location.reload())),
  o365Status: (email: string): Promise<boolean> => (inTauri ? invoke("o365_status", { email }) : Promise.resolve(false)),
  o365SignOut: (accountId: string, email: string): Promise<void> =>
    inTauri ? invoke("o365_sign_out", { accountId, email }) : desktopOnly(),
  /** Connexion Google ; `mail` : autoriser aussi le courrier (compte réglé en OAuth2). */
  googleSignIn: (email: string, clientId: string, clientSecret: string, mail = false): Promise<void> =>
    inTauri ? invoke("google_sign_in", { email, clientId, clientSecret, mail }) : desktopOnly(),
  googleStatus: (email: string): Promise<{ signedIn: boolean; hasClient: boolean }> =>
    inTauri ? invoke("google_status", { email }) : Promise.resolve({ signedIn: false, hasClient: false }),
  googleSignOut: (accountId: string, email: string): Promise<void> =>
    inTauri ? invoke("google_sign_out", { accountId, email }) : desktopOnly(),
  oauthStatus: (email: string): Promise<OAuthStatus> => (inTauri ? invoke("oauth_status", { email }) : mock.oauthStatus(email)),

  /** Oublie l'ID d'application Outlook.com proposé aux nouveaux comptes (lot MS2). */
  oauthForgetClientId: (email: string): Promise<OAuthStatus> =>
    inTauri ? invoke("oauth_forget_client_id", { email }) : mock.oauthForgetClientId(email),

  /** Ouvre une adresse web dans le navigateur du système. */
  /** Mode portable : données à côté de l'exécutable, coffre protégé par un mot de passe maître. */
  portableStatus: (): Promise<{ portable: boolean; hasVault: boolean; unlocked: boolean; plainCache?: boolean }> =>
    inTauri ? invoke("portable_status") : Promise.resolve({ portable: false, hasVault: false, unlocked: true }),
  portableUnlock: (password: string): Promise<void> => (inTauri ? invoke("portable_unlock", { password }) : Promise.resolve()),
  portableChangePassword: (old: string, next: string): Promise<void> =>
    inTauri ? invoke("portable_change_password", { old, new: next }) : Promise.resolve(),
  /** Fenêtre secondaire (message, rédaction), créée par l'application. */
  /** `sources` : messages dont une fenêtre de rédaction peut reprendre les pièces jointes (transfert). */
  openWindow: (
    label: string,
    url: string,
    title: string,
    width: number,
    height: number,
    sources: number[] = [],
    init: string | null = null,
    settings: string | null = null,
  ): Promise<void> => invoke("open_window", { label, url, title, width, height, sources, init, settings }),
  /** Fenêtre secondaire : réglages et brouillon de départ confiés à son ouverture. */
  windowBootstrap: (): Promise<{ settings: string; init: string | null }> => invoke("window_bootstrap"),
  /** Fenêtre secondaire : prévient la fenêtre principale (par le backend). */
  notifyMain: (event: unknown): Promise<void> => invoke("notify_main", { event }),
  /** Copie de secours d'un brouillon (`null` : la retirer), gardée dans le cache chiffré ; `key` : brouillon de la fenêtre principale. */
  saveDraftBackup: (backup: string | null, key?: string): Promise<void> => invoke("save_draft_backup", { backup, key: key ?? null }),
  /** Fenêtre principale : copies de secours gardées par le backend. */
  draftBackups: (): Promise<[string, string][]> => (inTauri ? invoke("draft_backups") : Promise.resolve([])),
  clearDraftBackup: (key: string): Promise<void> => (inTauri ? invoke("clear_draft_backup", { key }) : Promise.resolve()),
  /** Connexions Google / Outlook.com à refaire (expirées ou révoquées). */
  /** Connexions à refaire ; `scope` : ce que sert le jeton (courrier, agenda et contacts, ou les deux). */
  authPending: (): Promise<{ provider: "google" | "o365"; user: string; scope?: "mail" | "pim" | "all" }[]> =>
    inTauri ? invoke("auth_pending") : Promise.resolve([]),
  /** Langue de l'interface, pour les notifications produites par l'application. */
  setLanguage: (language: string): Promise<void> =>
    inTauri ? invoke("set_language", { language }) : Promise.resolve(),
  /**
   * Rappel de rendez-vous : notification du bureau. `target` : ce qu'ouvre un
   * clic dessus (lot IF7b) ; sans cible, la fenêtre principale.
   */
  showReminder: (summary: string, body: string, target?: NotificationTarget): Promise<void> =>
    inTauri ? invoke("show_reminder", { summary, body, target: target ?? null }) : Promise.resolve(),
  /**
   * Nouveaux messages restés dans une boîte de réception après les règles :
   * notification du bureau (lot B4), une par compte, qui additionne les
   * messages tant qu'elle reste affichée (lots M1 et P). `summary` et `body`
   * servent pour un message seul, `accountName` pour plusieurs. `target` : ce
   * qu'ouvre un clic sur la notification d'un message seul (lot IF7b) ; pour
   * plusieurs, le backend ouvre la boîte de réception du compte.
   */
  notifyNewMail: (
    account: string,
    added: number,
    summary: string,
    body: string,
    accountName: string,
    target: NotificationTarget,
  ): Promise<void> =>
    inTauri ? invoke("notify_new_mail", { account, added, summary, body, accountName, target }) : Promise.resolve(),
  /** Messages annoncés d'un compte tous lus ou partis : sa notification est retirée (lot IF7b). */
  dismissNewMail: (account: string): Promise<void> => (inTauri ? invoke("dismiss_new_mail", { account }) : Promise.resolve()),
  /** Fermer la fenêtre principale la cache dans la zone de notification (lot B3). */
  setKeepInTray: (keep: boolean): Promise<void> => (inTauri ? invoke("set_keep_in_tray", { keep }) : Promise.resolve()),
  /** Règles et signatures du cache chiffré (audit S8) : (clé, valeur). */
  prefsGet: (): Promise<[string, string][]> => (inTauri ? invoke("prefs_get") : Promise.resolve([])),
  prefsSet: (key: string, value: string | null): Promise<void> => (inTauri ? invoke("prefs_set", { key, value }) : Promise.resolve()),
  /** Nouvelle version publiée sur GitHub (lot K1) ; null : à jour. */
  checkUpdate: (): Promise<NewVersion | null> => (inTauri ? invoke("check_update") : mock.checkUpdate()),
  /** « Rechercher une mise à jour » : GitHub interrogé quel que soit le paquet (lot RC2). */
  checkUpdateNow: (): Promise<NewVersion | null> => (inTauri ? invoke("check_update_now") : mock.checkUpdate()),
  /** Provenance des mises à jour (lot PK1) : signalées par Librix Mail, ou installées par Flatpak ou Snap. */
  updateChannel: (): Promise<UpdateChannel> => (inTauri ? invoke("update_channel") : Promise.resolve("github")),
  openUrl: (url: string): Promise<void> =>
    inTauri ? invoke("open_url", { url }) : Promise.resolve(void window.open(url, "_blank", "noopener")),

  listAccountConfigs: (): Promise<AccountConfig[]> =>
    inTauri ? invoke("list_account_configs") : mock.listAccountConfigs(),

  /** Réglages d'un compte trouvés d'après son adresse, sans mot de passe (lot I1). */
  detectAccount: (email: string): Promise<Detected> =>
    inTauri ? invoke("detect_account", { email }) : mock.detectAccount(email),

  /** Empreinte du certificat de Proton Mail Bridge sur cet ordinateur, à confirmer avant de l'épingler (lot I3). */
  bridgeCertificate: (port: number, security: Security): Promise<string> =>
    inTauri ? invoke("bridge_certificate", { port, security }) : mock.bridgeCertificate(),

  testAccount: (config: AccountConfig): Promise<TestReport> =>
    inTauri ? invoke("test_account", { config }) : mock.testAccount(config),

  addAccount: (config: AccountConfig): Promise<Account> =>
    inTauri ? invoke("add_account", { config }) : mock.addAccount(config),

  /** Mot de passe vide = inchangé. */
  updateAccount: (config: AccountConfig): Promise<Account> =>
    inTauri ? invoke("update_account", { config }) : desktopOnly(),

  removeAccount: (id: string): Promise<void> =>
    inTauri ? invoke("remove_account", { id }) : desktopOnly(),
  /** Nouvel ordre des comptes (lot RC1), repris partout où ils sont listés. */
  reorderAccounts: (ids: string[]): Promise<void> =>
    inTauri ? invoke("reorder_accounts", { ids }) : desktopOnly(),
  /** Pastille des non lus sur l'icône de la barre des tâches (Windows, lot RC2). */
  setUnreadBadge: (count: number): Promise<void> => (inTauri ? invoke("set_unread_badge", { count }) : Promise.resolve()),
  /** Journal sur disque (lot RC2) : dossier et mode détaillé. */
  logStatus: (): Promise<{ dir: string | null; detailed: boolean }> =>
    inTauri ? invoke("log_status") : Promise.resolve({ dir: null, detailed: false }),
  /** Erreur montrée par l'interface, notée aussi au journal (lot RC2). */
  logUiError: (text: string): Promise<void> => (inTauri ? invoke("log_ui_error", { text }) : Promise.resolve()),
  logOpenFolder: (): Promise<void> => (inTauri ? invoke("log_open_folder") : desktopOnly()),
  /** Fin du journal, pour « Copier le journal ». */
  logText: (): Promise<string> => (inTauri ? invoke("log_text") : Promise.resolve("")),
  logSetDetailed: (on: boolean): Promise<void> => (inTauri ? invoke("log_set_detailed", { on }) : Promise.resolve()),
};

export const runningInTauri = inTauri;

/** Contenu d'une sauvegarde, avant import. */
export interface BackupInfo {
  created: number;
  accounts: { name: string; email: string }[];
  localItems: number;
  /** Règles de tri reprises (audit S16). */
  rules?: number;
}
