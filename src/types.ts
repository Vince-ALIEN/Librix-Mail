// Miroir des types Rust de mail-core (sérialisés en camelCase).

export type FolderRole = "inbox" | "drafts" | "sent" | "archive" | "trash" | "junk" | "custom";

export interface Account {
  id: string;
  name: string;
  email: string;
  color: string;
}

export interface Folder {
  id: string;
  accountId: string;
  name: string;
  path: string;
  parentId: string | null;
  depth: number;
  role: FolderRole;
  unread: number;
  total: number;
  /** Abonné sur le serveur ; sinon visible seulement en vue « Comptes séparés ». */
  subscribed: boolean;
}

export interface Flags {
  seen: boolean;
  flagged: boolean;
  answered: boolean;
  /** Mots-clés IMAP (lot ET) : étiquettes, et marques d'autres logiciels (voir `labels.ts`). */
  keywords: string[];
}

export interface MessageSummary {
  id: number;
  folderId: string;
  accountId: string;
  fromName: string;
  fromEmail: string;
  subject: string;
  preview: string;
  /** Timestamp Unix en secondes. */
  date: number;
  flags: Flags;
  hasAttachments: boolean;
  /** UID IMAP dans son dossier (0 : inconnu). */
  uid?: number;
}

export interface Message extends MessageSummary {
  to: string;
  bodyHtml: string;
  /** Adresses seules, pour Répondre / Répondre à tous. */
  toList: string[];
  ccList: string[];
  /** Tous les destinataires « À » et « Cc », « Nom <adresse> » (lot DT) ; vides pour un corps gardé avant la 0.8.1. */
  toNames?: string[];
  ccNames?: string[];
  replyTo: string[];
  messageId: string;
  references: string;
  attachments: AttachmentInfo[];
  /** Images distantes autorisées (déjà intégrées au message en cache). */
  imagesAllowed: boolean;
  /** Corps nettoyé par le backend (liste blanche) : citation, brouillons. */
  bodySimple: string;
  /** Corps en texte brut (mode d'affichage « Texte »). */
  bodyText: string;
  /**
   * Signature S/MIME vérifiée par le backend, en JSON (lot D1, voir
   * `src/signature.ts`) ; vide si le message n'est pas signé, « ? » s'il n'a
   * pas encore été examiné.
   */
  signature?: string;
  /**
   * Message chiffré en S/MIME (lot D3a) : vide s'il ne l'est pas, « ok » une
   * fois déchiffré en mémoire, sinon la raison (traduite) pour laquelle il ne
   * l'a pas été.
   */
  encryption?: string;
  /**
   * Expéditeur que le serveur de réception n'a pas pu authentifier (lot G1) :
   * vide, « dmarc » (le domaine refuse ce message) ou « spf » (serveur d'envoi
   * non autorisé, sans signature valide).
   */
  senderCheck?: string;
  /** Expéditeur authentifié par le serveur de réception (lot IM). */
  senderVerified?: boolean;
  /** Accusé de lecture demandé (lot AR) : adresse où l'envoyer, vide sinon. */
  receiptTo?: string;
  /** Prudence pour cet accusé : vide, « return-path », « several » ou « unverified » (voir `mdn.rs`). */
  receiptCheck?: string;
  /** Désabonnement proposé (lot DS) : vide, « one-click », « mail » ou « link » (voir `unsubscribe.rs`). */
  unsubscribe?: string;
  /** Adresse du désabonnement (`https://…` ou `mailto:…`). */
  unsubscribeTo?: string;
}

/** Avancement du téléchargement pour la lecture hors connexion. */
export interface PrefetchReport {
  fetched: number;
  remaining: number;
  done: boolean;
}

export interface AttachmentInfo {
  /** Position dans le message, pour le téléchargement. */
  index: number;
  name: string;
  contentType: string;
  /** Octets. */
  size: number;
}

/** Pièce jointe envoyée : fichier choisi (base64) ou pièce d'un message (transfert). */
export interface AttachmentInput {
  name: string;
  contentType: string;
  data?: string;
  messageId?: number;
  index?: number;
}

/** Message rédigé, tel qu'envoyé au backend. */
export interface Draft {
  fromName: string;
  fromEmail: string;
  to: string[];
  cc: string[];
  bcc: string[];
  subject: string;
  html: string;
  inReplyTo: string | null;
  references: string | null;
  /** Texte brut : envoyé sans partie HTML. */
  plainText?: boolean;
  /** Clé d'envoi tirée une fois par fenêtre : même `Message-ID` à chaque essai. */
  sendKey?: string;
  /** Signé en S/MIME à l'envoi (lot D2). */
  sign?: boolean;
  /** Chiffré en S/MIME à l'envoi (lot D3b). */
  encrypt?: boolean;
  /** Accusé de lecture demandé (lot AR). */
  readReceipt?: boolean;
  /** Relance (lot RL) : prévenir si pas de réponse à cette heure (secondes Unix). */
  followUp?: number | null;
}

/** Réponse automatique d'absence d'un compte (lot AB), gardée dans son script Sieve. */
export interface Absence {
  enabled: boolean;
  subject: string;
  message: string;
  /** Premier et dernier jour (`AAAA-MM-JJ`), facultatifs. */
  start: string;
  end: string;
  contactsOnly: boolean;
  /** Une réponse par expéditeur tous les `days` jours (1 à 30). */
  days: number;
  /** Script actif avant que Librix Mail ne prenne sa place. */
  previous: string;
}

export interface AbsenceState {
  /** Fonction proposée pour ce compte ; sinon `reason` dit pourquoi. */
  available: boolean;
  reason: string;
  absence: Absence;
  /** Script de Librix Mail actif sur le serveur. */
  active: boolean;
  /** Autre script actif, que Librix Mail ne touche pas sans accord. */
  otherActive: string;
  /**
   * Qui répond : le serveur par Sieve (lot AB), Outlook.com par son API, sans
   * objet ni délai (lot AB2), ou Librix Mail lui-même tant qu'il est ouvert (lot AC).
   */
  responder: AbsenceResponder;
  /** Réponses déjà parties pendant l'absence répondue par Librix Mail. */
  replied: AbsenceReply[];
}

export type AbsenceResponder = "sieve" | "api" | "app";

/** Réponse d'absence envoyée par Librix Mail (lot AC). */
export interface AbsenceReply {
  email: string;
  name: string;
  /** Heure de l'envoi (secondes Unix). */
  at: number;
}

/** Que faire d'un autre script actif : demander, prendre sa place, ou déposer seulement. */
export type AbsenceMode = "ask" | "take-over" | "store-only";

/** Relance d'un message envoyé (lot RL), gardée par le backend. */
export interface FollowUp {
  accountId: string;
  /** `Message-ID` sans chevrons. */
  messageId: string;
  /** Échéance, en secondes Unix. */
  due: number;
  sentAt: number;
  subject: string;
  to: string[];
  /** Copie en cache du message envoyé (absente tant qu'« Éléments envoyés » n'est pas relu). */
  sentId: number | null;
}

/** Certificat d'un correspondant, gardé sur ses messages signés (lot D3b). */
export interface CorrespondentInfo {
  address: string;
  name: string;
  issuer: string;
  fingerprint: string;
  notAfter: number;
  /** Venu d'une autorité de confiance. */
  verified: boolean;
  /** Dernière fois vu sur un message signé (secondes depuis 1970). */
  seen: number;
  /** Son dernier message signé annonçait AES-256-GCM ; null : rien d'annoncé (lot GC). */
  aes256Gcm: boolean | null;
  /** Chiffrement choisi pour lui écrire (lot GC). */
  cipher: CipherChoice;
}

/** Chiffrement des messages à un correspondant : selon ce qu'il annonce, ou imposé (lot GC). */
export type CipherChoice = "auto" | "gcm" | "cbc";

/** Certificat de signature S/MIME d'un compte (lot D2). */
export interface SmimeIdentity {
  name: string;
  addresses: string[];
  issuer: string;
  fingerprint: string;
  /** Validité, en secondes depuis 1970. */
  notBefore: number;
  notAfter: number;
  /** « Signer » enfoncé à l'ouverture d'une rédaction. */
  signByDefault: boolean;
}

/** Compte qui peut signer, pour la rédaction. */
export interface SigningAccount {
  accountId: string;
  signByDefault: boolean;
  /** Certificat lu, ou fichier présent mais illisible (audit S4). */
  state: "ready" | "unreadable";
}

export interface SendReport {
  recipients: number;
  /** Dossier où la copie a été déposée. */
  savedIn: string | null;
  warning: string | null;
}

/** Bilan de « Restaurer » (hors d'« Éléments supprimés »). */
export interface RestoreReport {
  report: MoveReport;
  /** Messages sans dossier d'origine connu, remis dans la boîte de réception. */
  toInbox: number;
}

export interface MoveReport {
  moved: { oldId: number; newId: number }[];
  failed: { id: number; reason: string }[];
  sameAccount: number;
  crossAccount: number;
  /** Hors connexion : déplacements mis en attente, faits au retour du réseau. */
  queued?: number;
}

/** Brouillon enregistré dans « Brouillons ». */
export interface SavedDraft {
  id: number;
  folderId: string;
}

/** Brouillon repris pour continuer sa rédaction. */
export interface DraftContent {
  id: number;
  accountId: string;
  to: string;
  cc: string;
  bcc: string;
  subject: string;
  html: string;
  plainText: boolean;
  inReplyTo: string | null;
  references: string | null;
  attachments: { name: string; contentType: string; size: number; data: string }[];
  /** Brouillon chiffré : « Chiffrer » enfoncé à la reprise (lot D4). */
  encrypt?: boolean;
}

/** Destinataires d'un message à chiffrer (lot D4). */
export interface RecipientCheck {
  /** Sans certificat : l'envoi chiffré est refusé. */
  missing: string[];
  /** Certificat d'une autorité inconnue. */
  unverified: string[];
}

/** Filtre des indésirables (lot SP2) : signalements appris dans chaque sens. */
/** De quoi annuler un signalement (lot SP1) : le message est retrouvé par son Message-ID. */
export interface JunkUndo {
  /** Identifiant du message avant le signalement. */
  id: number;
  account: string;
  key: string;
  messageId: string | null;
  /** Dossier d'où il venait. */
  from: string;
  /** Dossier où il a été rangé ; `null` s'il n'a pas bougé. */
  to: string | null;
  /** Signalé comme indésirable (sinon comme légitime). */
  junk: boolean;
}

/** Signalement fait (lot SP1) : messages déplacés, et de quoi l'annuler. */
export interface JunkReport extends MoveReport {
  undo: JunkUndo[];
}

export interface JunkStatus {
  spam: number;
  ham: number;
  /** Signalements nécessaires dans chaque sens avant le tri automatique. */
  needed: number;
  ready: boolean;
}

/** Accès des assistants IA par MCP (lot MCP1), tel que l'application le voit. */
export interface McpStatus {
  enabled: boolean;
  /** Comptes ouverts à l'accès. */
  accounts: string[];
  /** Préparation de brouillons autorisée (lot MCP2), jamais d'envoi. */
  drafts: boolean;
  /** Pourquoi l'accès n'est pas proposé ici (version portable, Flatpak, Snap) ; vide sinon. */
  unsupported: string;
  /** Mistral Vibe a déjà été lancé sur cet ordinateur (dossier ~/.vibe). */
  vibeFound: boolean;
  configFile: string;
  /** Serveur déclaré dans la configuration de Vibe. */
  declared: boolean;
  /** Problème avec la configuration de Vibe ; vide sinon. */
  problem: string;
}

/** Sensibilité du tri automatique (lot SP3). */
export type JunkSensitivity = "careful" | "normal" | "strict";

/** Messages classés indésirables par le tri automatique (lot SP3). */
export interface JunkSortReport {
  /** Identifiants (avant déplacement) des messages classés. */
  classified: number[];
  report: MoveReport;
}

/** Connexion Outlook.com d'une adresse et ID d'application connu (lots M, MS2). */
export interface OAuthStatus {
  signedIn: boolean;
  hasClientId: boolean;
  /** L'ID connu (il n'a rien de secret), vide s'il n'y en a pas. */
  clientId: string;
  /** `account` : celui de la connexion de ce compte ; `lastUsed` : le dernier utilisé, proposé. */
  clientOrigin: "account" | "lastUsed" | null;
}

/** Place d'un message dans une recherche : la page suivante commence après lui (lot VT3). */
export interface SearchCursor {
  date: number;
  row: number;
}

/** Page de résultats d'une recherche dans le cache (lot VT3). */
export interface LocalSearch {
  results: MessageSummary[];
  /** Suite, plus ancienne ; `null` : tout est rendu. */
  next: SearchCursor | null;
  /** Messages en cache sans leur contenu (première page, recherche avec des mots). */
  withoutBody: number;
}

export interface SearchReport {
  results: MessageSummary[];
  errors: AccountError[];
  /** Dossiers non parcourus : recherche arrêtée au bout de 30 s (lot J14). */
  unfinished: number;
  /**
   * Parmi eux, ceux des comptes qui ne gardent pas le contenu des messages
   * ici (lot VT3) : seuls ceux-là peuvent cacher des résultats.
   */
  unfinishedUncached: number;
}

export interface FlushReport {
  done: number;
  remaining: number;
}

/** Nouveaux messages signalés par le serveur (IMAP IDLE). */
export interface MailChanged {
  accountId: string;
  folderId: string;
}

// ---------------------------------------------------------------- comptes

/** Type de connexion sécurisée. */
export type Security = "auto" | "sslTls" | "startTls" | "none";
/** « normal » = mot de passe normal (LOGIN) ; « plain » = AUTHENTICATE PLAIN. */
export type AuthMethod = "normal" | "plain" | "oauth2";

export interface ServerConfig {
  host: string;
  port: number;
  security: Security;
  auth: AuthMethod;
  username: string;
  password: string;
  /** Empreinte SHA-256 du certificat de Proton Mail Bridge (127.0.0.1 seulement, lot I3) ; vide : vérification habituelle. */
  pinnedCert?: string;
}

/** Provenance des mises à jour (lot PK1) : `github` (signalées par Librix Mail), `flatpak` ou `snap` (installées par le magasin de logiciels). */
export type UpdateChannel = "github" | "flatpak" | "snap";

/** Nouvelle version publiée sur GitHub (lot K1). */
export interface NewVersion {
  version: string;
  /** Page de la version sur GitHub (construite par le backend). */
  url: string;
}

export interface AccountConfig {
  id: string;
  name: string;
  email: string;
  /** Nom vu par les destinataires (« De : »). */
  displayName: string;
  color: string;
  imap: ServerConfig;
  smtp: ServerConfig;
  smtpSameCredentials: boolean;
  /** ID d'application Outlook.com (comptes OAuth2). */
  oauthClientId: string;
  /** Contacts et agenda (CardDAV/CalDAV) : vide = recherche automatique, « - » = désactivé. */
  davUrl?: string;
  /** Contacts (CardDAV) s'ils sont sur un autre serveur que l'agenda ; vide = même serveur. */
  cardUrl?: string;
  /** Contenu des messages téléchargé d'avance pour la lecture hors connexion (absent : oui). */
  offlineBodies?: boolean;
}

// ---------------------------------------------------------------- contacts et agenda

/** Carnet d'adresses ou agenda (`account` = « local » : sur cet ordinateur). */
export interface PimCollection {
  account: string;
  url: string;
  kind: "contacts" | "calendar";
  name: string;
  color: string;
  /** Agenda : types d'éléments acceptés (« VEVENT VTODO », lot TA) ; vide : inconnus. */
  components?: string;
}

/** Tâche d'un agenda (lot TA, `VTODO`). */
export interface Task {
  id: string;
  source: string;
  calendar: string;
  uid: string;
  summary: string;
  description: string;
  /** Échéance : date seule (`AAAAMMJJ`) ou date et heure ; vide : aucune. */
  due: When;
  completed: boolean;
  /** Moment où elle a été terminée (UTC), vide sinon. */
  completedAt: string;
  /** 0 aucune, 1 la plus haute … 9 la plus basse. */
  priority: number;
  /** Tâche répétée : la répétition est gardée telle quelle. */
  recurring: boolean;
}

export interface Contact {
  id: string;
  source: string;
  uid: string;
  /** Nom affiché (FN). */
  name: string;
  /** Prénom et nom de famille (N). */
  givenName?: string;
  familyName?: string;
  emails: string[];
  phones: string[];
  organization: string;
  /** Fonction (vCard `TITLE`). */
  title?: string;
  /** Site internet (premier `URL` de la vCard). */
  url?: string;
  note: string;
  /** Groupe de contacts (lot GR). */
  group?: boolean;
  /** Membres d'un groupe : `UID` de leurs fiches, ou `mailto:adresse`. */
  members?: string[];
}

/** Date (`20261103`) ou date-heure (`20261103T140000`, `…Z`) iCalendar, avec son fuseau. */
export interface When {
  value: string;
  tzid: string;
}

export interface CalEvent {
  id: string;
  source: string;
  calendar: string;
  uid: string;
  summary: string;
  location: string;
  description: string;
  start: When;
  end: When;
  duration: string;
  allDay: boolean;
  rrule: string;
  exdates: string[];
  /** Occurrence modifiée d'une série (même uid). */
  recurrenceId: string;
  organizer: string;
  /** Rappel en minutes avant le début ; null ou absent : aucun. */
  reminder?: number | null;
  /** Version fixée par l'organisateur (SEQUENCE). */
  sequence?: number;
  /** STATUS en majuscules (CONFIRMED, TENTATIVE, CANCELLED), vide s'il n'y en a pas. */
  status?: string;
  /** Invités et leur réponse (lot H1), lus seulement. */
  attendees?: Attendee[];
  /** Adresse de l'organisateur (`organizer` porte son nom quand il en a un). */
  organizerEmail?: string;
}

/** Invité d'un rendez-vous. */
export interface Attendee {
  email: string;
  /** Nom affiché, vide s'il n'y en a pas. */
  name: string;
  /** PARTSTAT en majuscules (ACCEPTED, DECLINED, TENTATIVE, NEEDS-ACTION…). */
  partstat: string;
}

export interface Suggestion {
  name: string;
  /** Vide pour un groupe. */
  email: string;
  contact: boolean;
  /** Groupe (lot GR), proposé par son nom. */
  group?: boolean;
  /** Groupe : adresses de ses membres, qui remplacent son nom. */
  members?: string[];
  /** Groupe : membres sans adresse (ou dont la fiche manque). */
  missing?: number;
}

export interface PimSyncReport {
  contacts: number;
  events: number;
  errors: AccountError[];
  /** Sites d'agenda trouvés hors du serveur du compte, à faire accepter (audit S17). */
  questions?: { accountId: string; site: string }[];
}

/** Réponse à une invitation (lot H1). */
export type InvitationAnswer = "accepted" | "tentative" | "declined";

export interface Invitation {
  events: CalEvent[];
  raw: string;
  /** METHOD du calendrier (REQUEST, CANCEL, REPLY…), vide s'il n'y en a pas. */
  method?: string;
  /**
   * Comptes qui peuvent répondre : celui qui a reçu l'invitation d'abord, puis
   * les autres comptes invités (lot H1b).
   */
  addresses?: MyAddress[];
}

/** Bilan d'un import de messages (lot E8a). */
export interface ImportReport {
  imported: number;
  failed: number;
  error: string | null;
  /** Arrêté après plusieurs refus de suite (serveur injoignable…). */
  stopped: boolean;
}

/** Compte qui peut répondre à une invitation, et sa réponse déjà donnée (lot H1). */
export interface MyAddress {
  account: string;
  email: string;
  name: string;
  answer: InvitationAnswer | null;
}

export interface AccountError {
  accountId: string;
  message: string;
}

export interface FolderListing {
  folders: Folder[];
  errors: AccountError[];
}

export interface CheckResult {
  ok: boolean;
  message: string;
}

/** Réglages trouvés d'après l'adresse (lot I1, commande `detect_account`). */
export type DetectSource = "builtin" | "ispdb" | "mx" | "srv" | "domain" | "guess";
/** Connexion : mot de passe, mot de passe d'application, navigateur (Google, Outlook.com) ou Proton Mail Bridge. */
export type DetectLogin = "password" | "appPassword" | "google" | "outlook" | "protonBridge";

export interface DetectedServer {
  host: string;
  port: number;
  security: Security;
}

export interface Detected {
  source: DetectSource;
  /** Nom du fournisseur ; vide s'il n'est pas connu. */
  provider: string;
  imap: DetectedServer;
  smtp: DetectedServer;
  username: string;
  login: DetectLogin;
  /** Serveurs désignés par le DNS hors du domaine de l'adresse : à signaler. */
  outsideDomain: boolean;
  /** Page d'aide du fournisseur (HTTPS), ou vide. */
  helpUrl: string;
}

export interface TestReport {
  imap: CheckResult;
  smtp: CheckResult;
}

/** Message rendu à la rédaction (envoi échoué ou annulé), ou gardé pour plus tard (lot W2). */
export interface ReturnedMessage {
  accountId: string;
  draft: Draft;
  attachments: AttachmentInput[];
  answeredId: number | null;
  draftId: number | null;
  /** Fenêtre de rédaction d'où vient le message (sa copie de secours) ; vide pour un message programmé. */
  window: string;
}

/** Message programmé (lot W2), tel que listé dans « À envoyer ». */
export interface ScheduledItem {
  id: number;
  accountId: string;
  /** Heure d'envoi, ou du nouvel essai, en secondes Unix. */
  sendAt: number;
  subject: string;
  to: string[];
  /** En attente d'un nouvel essai après un échec (lot BE2) ; absent pour un message programmé. */
  retry?: { attempts: number; reason: string } | null;
  /** En cours d'envoi (lot BE3) : ni modifiable, ni supprimable. */
  sending?: boolean;
}

/** Conversations d'un dossier (lot U2) : numéro de chaque message, et messages envoyés qui en font partie. */
export interface FolderConversations {
  conversation: Record<string, number>;
  sent: { conversation: number; message: MessageSummary }[];
}

/** Résultat de « Enregistrer sous… » : chemins écrits, pièces non enregistrées. */
export interface SavedAttachments {
  saved: string[];
  failed: { index: number; error: string }[];
}
