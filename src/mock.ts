// Maquette JS utilisée seulement hors de Tauri (aperçu navigateur).
// Mêmes règles que le Rust : même compte = déplacement simple,
// autre compte = copie avec nouvel identifiant puis suppression de la source.
import type { Absence, AbsenceMode, AbsenceState, Account, AccountConfig, AttachmentInput, FollowUp, ReturnedMessage, ScheduledItem, FolderConversations, CalEvent, Contact, Draft, DraftContent, PimCollection, Suggestion, Folder, FolderListing, FolderRole, Message, MessageSummary, MoveReport, NewVersion, RestoreReport, SavedDraft, Task, TestReport, Detected, JunkReport, JunkSensitivity, JunkSortReport, JunkStatus, JunkUndo, LocalSearch, McpStatus, OAuthStatus, SearchCursor, SearchReport } from "./types";
import { groupAddresses } from "./contact-groups";

const now = Math.floor(Date.now() / 1000);
const h = (hours: number) => now - hours * 3600;

const accounts: Account[] = [
  { id: "perso", name: "Gmail perso", email: "fabrice.perso@example.com", color: "#c4314b" },
  { id: "pro", name: "OVH pro", email: "contact@example.fr", color: "#0f6cbd" },
];

const roleNames: Record<FolderRole, string> = {
  inbox: "Boîte de réception",
  drafts: "Brouillons",
  sent: "Éléments envoyés",
  archive: "Archive",
  trash: "Éléments supprimés",
  junk: "Courrier indésirable",
  custom: "",
};

const folders: Folder[] = [];
function addFolder(accountId: string, path: string, role: FolderRole) {
  const parts = path.split("/");
  folders.push({
    id: `${accountId}:${path}`,
    accountId,
    name: role === "custom" ? parts[parts.length - 1] : roleNames[role],
    path,
    parentId: parts.length > 1 ? `${accountId}:${parts.slice(0, -1).join("/")}` : null,
    depth: parts.length - 1,
    role,
    unread: 0,
    total: 0,
    subscribed: true,
  });
}
for (const a of accounts) {
  addFolder(a.id, "INBOX", "inbox");
  addFolder(a.id, "Drafts", "drafts");
  addFolder(a.id, "Sent", "sent");
  addFolder(a.id, "Archive", "archive");
  addFolder(a.id, "Trash", "trash");
}
addFolder("perso", "Factures", "custom");
addFolder("pro", "Clients", "custom");
addFolder("pro", "Clients/Client A", "custom");

/**
 * Grande boîte (lot VT1a) : seulement quand les tests de la liste la
 * demandent (`librix.demo.big`, nombre de messages), jamais dans l'aperçu
 * ordinaire ni dans les autres tests.
 */
const bigCount = (() => {
  try {
    return Math.max(0, Math.min(20_000, Number(localStorage.getItem("librix.demo.big") ?? 0) || 0));
  } catch {
    return 0;
  }
})();
if (bigCount > 0) addFolder("perso", "Volumineux", "custom");

/** Texte sans balises, en temps linéaire (une expression `<[^>]*>` revenait en arrière, lot L2). */
function stripTags(html: string, gap = ""): string {
  let out = "";
  let at = 0;
  for (;;) {
    const open = html.indexOf("<", at);
    const close = open < 0 ? -1 : html.indexOf(">", open + 1);
    if (close < 0) return out + html.slice(at);
    out += html.slice(at, open) + gap;
    at = close + 1;
  }
}

/** HTML sans ses blocs `<script>…</script>`, en temps linéaire. */
function withoutScripts(html: string): string {
  const lower = html.toLowerCase();
  let out = "";
  let at = 0;
  for (;;) {
    const open = lower.indexOf("<script", at);
    const close = open < 0 ? -1 : lower.indexOf("</script>", open);
    if (close < 0) return out + html.slice(at);
    out += html.slice(at, open);
    at = close + "</script>".length;
  }
}

let nextId = 1;
const messages = new Map<number, Message>();
function add(folderId: string, fromName: string, fromEmail: string, subject: string, body: string, date: number, seen: boolean, flagged = false, attach = false) {
  const accountId = folderId.split(":")[0];
  const id = nextId++;
  messages.set(id, {
    id, folderId, accountId, fromName, fromEmail, subject,
    preview: stripTags(body, " ").replace(/\s+/g, " ").trim().slice(0, 140),
    date, flags: { seen, flagged, answered: false, keywords: [] }, hasAttachments: attach,
    to: accounts.find((a) => a.id === accountId)!.email, bodyHtml: body,
    toList: [accounts.find((a) => a.id === accountId)!.email], ccList: [], replyTo: [],
    messageId: `<demo-${id}@example.com>`, references: "",
    attachments: attach ? [{ index: 0, name: "document.pdf", contentType: "application/pdf", size: 184_320 }] : [],
    imagesAllowed: false,
    bodySimple: body,
    bodyText: stripTags(body),
  });
}
add("perso:INBOX", "Banque Exemple", "alertes@banque.example.com", "Votre relevé d'octobre est disponible", "<p>Bonjour,</p><p>Votre relevé de compte du mois d'octobre est disponible.</p><p>Consultez-le sur <a href=\"https://banque-exemple.example.net/connexion\">www.banque.example.com</a>.</p>", h(2), false, false, true);
add("perso:INBOX", "Marie Dupont", "marie.dupont@example.com", "Repas de dimanche", "<p>Coucou !</p><p>On se retrouve à 12 h 30 dimanche ?</p>", h(26), true, true);
add("perso:INBOX", "Librairie en ligne", "commandes@livres.example.com", "Votre commande a été expédiée", "<p>Votre commande arrivera sous 48 h.</p>", h(75), true);
add("perso:Factures", "Opérateur Box", "facture@box.example.com", "Votre facture internet d'octobre", "<p>Facture disponible.</p>", h(400), true, false, true);
add("pro:INBOX", "Sophie Bernard", "s.bernard@client-a.example.com", "Point d'avancement – migration CI/CD", "<p>Pouvons-nous caler un point jeudi ?</p>", h(1), false, true);
add("pro:INBOX", "Julien Petit", "julien.petit@client-b.example.com", "Devis pour l'audit d'architecture", "<p>Vous trouverez ci-joint le cahier des charges.</p>", h(22), true, false, true);
add("pro:INBOX", "Thomas Leroy", "t.leroy@client-a.example.com", "RE: RE: TR: RE: Réunion de lancement du projet de refonte du système d'information – planning, budget prévisionnel et répartition des lots", "<p>Je confirme pour mardi 14 h, salle Everest. J'ai ajouté le budget prévisionnel en pièce jointe.</p><blockquote style=\"border-left:3px solid #9e9e9e;padding-left:12px;margin-left:4px\"><p>Peux-tu confirmer le créneau et le lieu ?</p></blockquote>", h(3), false, false, true);
add("perso:INBOX", "Association des parents d'élèves", "bureau@ape.example.org", "Re: Re: Re: Fwd: Organisation de la kermesse de fin d'année : besoin de bénévoles pour les stands, la buvette et le rangement", "<p>Merci à tous pour vos réponses, voici le tableau des créneaux mis à jour.</p>", h(5), false);
add("pro:INBOX", "Claire Martin", "claire.martin@client-b.example.com", "RE: RE: RE: RE: RE: Problème de connexion VPN depuis la mise à jour du poste – ticket n° 48213", "<p>Le correctif a été déployé, pouvez-vous retester ?</p>", h(30), true, true);
add("pro:INBOX", "Cabinet comptable", "compta@cabinet.example.fr", "Pièces manquantes pour la clôture", "<p>Il nous manque trois justificatifs.</p>", h(48), false);
// Lettre de l'association : désabonnement par courrier proposé (lot DS).
for (const m of messages.values()) {
  if (m.fromEmail === "bureau@ape.example.org") {
    m.unsubscribe = "mail";
    m.unsubscribeTo = "mailto:sortir@ape.example.org?subject=unsubscribe";
  }
}
// Images distantes d'un expéditeur authentifié par le serveur (lot IM).
for (const m of messages.values()) {
  if (m.subject === "Votre commande a été expédiée") {
    m.bodyHtml = `<p>Votre commande arrivera sous 48 h.</p><p><img src="https://livres.example.com/suivi.png" alt="Suivi"></p>`;
    m.senderVerified = true;
  }
}
// Plusieurs destinataires et une copie (lot DT) : tous montrés, repliés au-delà de trois.
for (const m of messages.values()) {
  if (m.subject === "Point d'avancement – migration CI/CD") {
    m.toNames = [`Fabrice <${m.toList[0]}>`, "Sophie Bernard <s.bernard@client-a.example.com>", "Thomas Leroy <t.leroy@client-a.example.com>"];
    m.ccNames = ["Claire Martin <claire.martin@client-b.example.com>", "Dupont, Paul <p.dupont@client-a.example.com>"];
    m.toList = [m.toList[0], "s.bernard@client-a.example.com", "t.leroy@client-a.example.com"];
    m.ccList = ["claire.martin@client-b.example.com", "p.dupont@client-a.example.com"];
  }
}
// Pièces jointes montrées en aperçu (lot AP) : un PDF et une image.
for (const m of messages.values()) {
  if (m.subject === "Devis pour l'audit d'architecture") {
    m.attachments = [{ index: 0, name: "cahier-des-charges.pdf", contentType: "application/pdf", size: 1_024 }];
  } else if (m.subject.startsWith("RE: RE: TR: RE: Réunion de lancement")) {
    m.attachments = [{ index: 0, name: "plan-de-salle.png", contentType: "image/png", size: 2_048 }];
  }
}
// Accusé de lecture demandé par le cabinet (lot AR).
messages.get(nextId - 1)!.receiptTo = "compta@cabinet.example.fr";
// Étiquettes de Thunderbird (lot ET) : Important et À faire.
messages.get(nextId - 1)!.flags.keywords = ["$label1", "$label4"];
// Expéditeur usurpé, refusé par DMARC au serveur de réception (lot G1).
add("perso:INBOX", "Banque Exemple", "securite@banque.example.com", "Action requise : vérifiez votre compte", "<p>Votre compte sera suspendu sous 24 h. Confirmez vos identifiants.</p>", h(50), true);
messages.get(nextId - 1)!.senderCheck = "dmarc";
// Message envoyé : son destinataire est proposé à la complétion (lot J13).
add("pro:Sent", "Moi", "moi@pro.example.com", "Compte rendu de la réunion", "<p>Voici le compte rendu.</p>", h(72), true);
messages.get(nextId - 1)!.toList = ["jules.bernard@partenaire.example.org"];
// Réponse envoyée à un message reçu : une conversation de deux messages (lot U2).
add("pro:Sent", "Moi", "moi@pro.example.com", "RE: Devis pour l'audit d'architecture", "<p>Merci, je regarde le cahier des charges.</p>", h(1), true);

// Grande boîte (lot VT1a) : un message par jour sur plusieurs années, « n° 0001 » le
// plus ancien, le dernier numéro le plus récent ; un sur trois non lu, un sur cinquante suivi.
for (let i = 1; i <= bigCount; i++) {
  const n = String(i).padStart(4, "0");
  add("perso:Volumineux", `Expéditeur ${i % 37}`, `exp${i % 37}@example.com`, `Message volumineux n° ${n}`, `<p>Message ${n}</p>`, h(1000 + (bigCount - i) * 24), i % 3 !== 0, i % 50 === 0);
}

function summary(m: Message): MessageSummary {
  const { to, bodyHtml, ...s } = m;
  void to;
  void bodyHtml;
  // Un UID par message, comme sur un serveur IMAP (repère des règles, audit P8).
  return { ...s, uid: s.uid ?? m.id };
}
const delay = <T,>(v: T) => new Promise<T>((r) => setTimeout(() => r(structuredClone(v)), 30));

export const listAccounts = () => delay(accounts);

export const listFolders = (): Promise<FolderListing> =>
  delay({
    folders: folders.map((f) => {
      const inFolder = [...messages.values()].filter((m) => m.folderId === f.id);
      return { ...f, total: inFolder.length, unread: inFolder.filter((m) => !m.flags.seen).length };
    }),
    errors: [],
  });

export const desktopOnly = "Disponible uniquement dans l'application (npm run tauri dev).";

/**
 * Refus de la maquette : une vraie erreur (SonarQube S6671), affichée comme le
 * texte que rend le backend (`String(e)` donne le message seul, sans « Error: »).
 */
export class MockError extends Error {
  override toString(): string {
    return this.message;
  }
}

/** Nouveau dossier personnel (dossier « Plus tard » du lot PT, « Créer un dossier… »). */
export function createFolder(accountId: string, parentId: string | null, name: string): Promise<FolderListing> {
  const parent = folders.find((f) => f.id === parentId);
  addFolder(accountId, parent ? `${parent.path}/${name}` : name, "custom");
  return listFolders();
}

/** Test d'un compte : réussi avec le mot de passe « secret » (parcours de l'assistant, lot I2). */
export const testAccount = (config: AccountConfig): Promise<TestReport> => {
  const ok = config.imap.password === "secret";
  const refused = { ok: false, message: "Identifiant ou mot de passe refusé (AUTHENTICATIONFAILED)" };
  return delay({ imap: ok ? { ok: true, message: "connexion réussie" } : refused, smtp: ok ? { ok: true, message: "connexion réussie" } : refused });
};

/** Empreinte du certificat de Proton Mail Bridge de la maquette (lot I3). */
export const bridgeCertificate = () =>
  delay(Array.from({ length: 32 }, (_, i) => ((i * 37 + 11) % 256).toString(16).toUpperCase().padStart(2, "0")).join(":"));

/** Comptes ajoutés dans l'aperçu navigateur (lot I2) ; la liste des comptes de la maquette ne change pas. */
const accountConfigs: AccountConfig[] = [];

export const listAccountConfigs = () => delay(accountConfigs);

export function addAccount(config: AccountConfig): Promise<Account> {
  const account = { id: `ajout-${accountConfigs.length + 1}`, name: config.name, email: config.email, color: config.color };
  accountConfigs.push({ ...config, id: account.id, imap: { ...config.imap, password: "" }, smtp: { ...config.smtp, password: "" } });
  return delay(account);
}

/**
 * Réglages trouvés par la maquette (lot I2) : `exemple.fr` dans la base de
 * Thunderbird, `hebergeur.example` par le DNS hors du domaine, `gmail.com` par
 * Google, `proton.me` par Bridge (lot I3) ; tout autre domaine : rien trouvé.
 */
export function detectAccount(email: string): Promise<Detected> {
  const domain = email.split("@")[1]?.toLowerCase() ?? "";
  const tls = (host: string, port: number) => ({ host, port, security: "sslTls" as const });
  const base = { username: email, login: "password" as const, outsideDomain: false, helpUrl: "" };
  if (domain === "exemple.fr") {
    return delay<Detected>({ ...base, source: "ispdb", provider: "Exemple Mail", imap: tls("imap.exemple.fr", 993), smtp: tls("smtp.exemple.fr", 465) });
  }
  if (domain === "hebergeur.example") {
    return delay<Detected>({ ...base, source: "srv", provider: "", imap: tls("imap.mail-hote.example", 993), smtp: tls("smtp.mail-hote.example", 465), outsideDomain: true });
  }
  if (domain === "proton.me") {
    const local = (port: number) => ({ host: "127.0.0.1", port, security: "startTls" as const });
    return delay<Detected>({ ...base, source: "builtin", provider: "Proton Mail", login: "protonBridge", imap: local(1143), smtp: local(1025) });
  }
  if (domain === "outlook.fr") {
    const smtp = { host: "smtp-mail.outlook.com", port: 587, security: "startTls" as const };
    return delay<Detected>({ ...base, source: "builtin", provider: "Outlook.com", login: "outlook", imap: tls("outlook.office365.com", 993), smtp });
  }
  if (domain === "gmail.com") {
    return delay<Detected>({ ...base, source: "builtin", provider: "Gmail", login: "google", imap: tls("imap.gmail.com", 993), smtp: tls("smtp.gmail.com", 465) });
  }
  return new Promise((_, reject) => setTimeout(() => reject(new MockError(`Aucun réglage trouvé pour ${domain} : saisissez les serveurs à la main.`)), 30));
}

export const listMessages = (folderId: string) =>
  delay(
    [...messages.values()]
      .filter((m) => m.folderId === folderId)
      .sort((a, b) => b.date - a.date)
      .map(summary),
  );

/** Comme le backend (audit P7) : vues du corps calculées à la demande. */
export function getMessage(id: number): Promise<Message> {
  const m = messages.get(id);
  return m ? delay({ ...m, bodySimple: "", bodyText: "" }) : Promise.reject(new MockError(`introuvable : message #${id}`));
}

export function bodyViews(html: string): Promise<{ simple: string; text: string }> {
  const simple = withoutScripts(html);
  return delay({ simple, text: stripTags(simple) });
}

/** « Afficher les images » de la maquette : images remplacées par une image intégrée. */
export async function showImages(id: number): Promise<Message> {
  const m = messages.get(id);
  if (!m) throw new MockError("Message absent du cache : rouvrez-le.");
  m.bodyHtml = m.bodyHtml.replace(/src="https?:[^"]*"/g, 'src="data:image/gif;base64,R0lGODlhAQABAAAAACw="');
  m.imagesAllowed = true;
  return { ...m };
}

export async function setSeen(ids: number[], seen: boolean) {
  ids.forEach((id) => { const m = messages.get(id); if (m) m.flags.seen = seen; });
}

export async function setFlagged(ids: number[], flagged: boolean) {
  ids.forEach((id) => { const m = messages.get(id); if (m) m.flags.flagged = flagged; });
}

/** Accusé de lecture « envoyé » (lot AR) : le message est marqué `$MDNSent`. */
export async function sendReceipt(id: number) {
  await setLabel([id], "$MDNSent", true);
}

/** Désabonnement « fait » (lot DS) : le message est marqué. */
export async function unsubscribe(id: number) {
  await setLabel([id], "$LibrixUnsubscribed", true);
}

export async function setLabel(ids: number[], keyword: string, on: boolean) {
  if (!/^[\x21-\x7e]{1,64}$/.test(keyword) || /[(){%*"\\\]]/.test(keyword)) throw new MockError(`Étiquette invalide : « ${keyword} »`);
  ids.forEach((id) => {
    const m = messages.get(id);
    if (!m) return;
    const rest = m.flags.keywords.filter((k) => k.toLowerCase() !== keyword.toLowerCase());
    m.flags.keywords = on ? [...rest, keyword] : rest;
  });
}

export async function moveMessages(ids: number[], targetFolderId: string): Promise<MoveReport> {
  const target = folders.find((f) => f.id === targetFolderId);
  if (!target) throw new MockError(`destination invalide : ${targetFolderId}`);
  const report: MoveReport = { moved: [], failed: [], sameAccount: 0, crossAccount: 0 };
  for (const id of ids) {
    const m = messages.get(id);
    if (!m) { report.failed.push({ id, reason: `introuvable : message #${id}` }); continue; }
    if (m.folderId === target.id) continue;
    if (m.accountId === target.accountId) {
      m.folderId = target.id;
      report.moved.push({ oldId: id, newId: id });
      report.sameAccount++;
    } else {
      const newId = nextId++;
      messages.set(newId, { ...structuredClone(m), id: newId, folderId: target.id, accountId: target.accountId });
      messages.delete(id);
      report.moved.push({ oldId: id, newId });
      report.crossAccount++;
    }
  }
  return report;
}

// ---------------------------------------------------------------- envoi

// Ouvert au premier envoi seulement : un canal ouvert dès le chargement garderait
// Node actif à la fin des tests sans navigateur (npm test).
let sendChannel: BroadcastChannel | null = null;
function announce(event: unknown) {
  if (typeof BroadcastChannel === "undefined") return;
  sendChannel ??= new BroadcastChannel("librix");
  sendChannel.postMessage(event);
}

/**
 * Envoi simulé comme par le backend (lot E1) : « envoi en cours », puis le
 * résultat, annoncés à la fenêtre principale (lot E4, tests de l'interface).
 * Une adresse qui commence par `echec@` simule un serveur qui refuse le message.
 */
export async function sendMessage(
  accountId: string,
  draft: Draft,
  answeredId: number | null,
  attachments: AttachmentInput[],
  draftId: number | null,
  delay = 0,
): Promise<void> {
  const recipients = [...draft.to, ...draft.cc, ...draft.bcc];
  if (recipients.length === 0) throw new MockError("Ajoutez au moins un destinataire.");
  const sendKey = draft.sendKey ?? "";
  // Délai d'annulation (lot W1) : comme le backend, le message attend, annulable.
  // Dans l'aperçu, la rédaction attend la fin du délai avant de se fermer :
  // l'annulation lui arrive de la fenêtre principale par un canal à part.
  if (delay > 0 && sendKey && typeof BroadcastChannel !== "undefined") {
    announce({ type: "sending", accountId, held: { sendKey, delay, until: Date.now() + delay * 1000 } });
    const cancels = new BroadcastChannel(HELD_CHANNEL);
    const cancelled = await new Promise<boolean>((resolve) => {
      cancels.onmessage = (e: MessageEvent<string>) => e.data === sendKey && resolve(true);
      setTimeout(() => resolve(false), delay * 1000);
    });
    cancels.close();
    if (cancelled) {
      announce({ type: "sendCancelled", accountId, draft, attachments, answeredId, draftId, window: "demo" });
      return;
    }
  } else {
    announce({ type: "sending", accountId });
  }
  const refused = recipients.find((a) => a.toLowerCase().startsWith("echec@"));
  if (refused) {
    announce({
      type: "sendFailed", error: `550 destinataire refusé : ${refused}`,
      accountId, draft, attachments, answeredId, draftId, window: "demo",
    });
    return;
  }
  noteFollowUps(accountId, draft);
  announce({
    type: "sent", report: { recipients: recipients.length, savedIn: roleNames.sent, warning: null }, accountId, answeredId,
  });
}

// ---------------------------------------------------------- relances (lot RL)

/** Relances de la maquette, gardées dans le stockage partagé par les fenêtres (la rédaction en ajoute). */
const FOLLOW_UPS = "librix.demo.relances";
const readFollowUps = (): FollowUp[] => JSON.parse(localStorage.getItem(FOLLOW_UPS) ?? "[]") as FollowUp[];
const writeFollowUps = (list: FollowUp[]) => localStorage.setItem(FOLLOW_UPS, JSON.stringify(list));
const bareId = (id: string) => id.trim().replace(/^</, "").replace(/>$/, "");

/** Après un envoi, comme le backend : une réponse met fin au suivi, une relance demandée est notée. */
function noteFollowUps(accountId: string, draft: Draft) {
  const parents = [draft.inReplyTo ?? "", draft.references ?? ""].join(" ").split(/\s+/).filter(Boolean).map(bareId);
  let list = readFollowUps().filter((f) => !(f.accountId === accountId && parents.includes(f.messageId)));
  if (draft.followUp) {
    list = [
      ...list,
      {
        accountId, messageId: `demo-envoi-${Date.now()}@example.com`, due: draft.followUp, sentAt: Math.floor(Date.now() / 1000),
        subject: draft.subject, to: [...draft.to, ...draft.cc], sentId: null,
      },
    ];
  }
  writeFollowUps(list);
}

export function followUps(): FollowUp[] {
  return readFollowUps().sort((a, b) => a.due - b.due);
}

export function followUpSet(ids: number[], due: number | null) {
  let list = readFollowUps();
  for (const id of ids) {
    const m = messages.get(id);
    if (!m) continue;
    const messageId = bareId(m.messageId);
    list = list.filter((f) => !(f.accountId === m.accountId && f.messageId === messageId));
    if (due !== null) {
      list.push({ accountId: m.accountId, messageId, due, sentAt: m.date, subject: m.subject, to: [...m.toList, ...m.ccList], sentId: m.id });
    }
  }
  writeFollowUps(list);
}

export function followUpCancel(accountId: string, messageId: string) {
  writeFollowUps(readFollowUps().filter((f) => !(f.accountId === accountId && f.messageId === messageId)));
}

/** Messages programmés de la maquette (lot W2), gardés dans le stockage partagé par les fenêtres. */
const SCHEDULED = "librix.demo.programmes";
type DemoScheduled = { id: number; sendAt: number; message: ReturnedMessage };
const readScheduled = (): DemoScheduled[] => JSON.parse(localStorage.getItem(SCHEDULED) ?? "[]") as DemoScheduled[];
const writeScheduled = (list: DemoScheduled[], sendAt: number | null = null) => {
  localStorage.setItem(SCHEDULED, JSON.stringify(list));
  announce({ type: "scheduled", sendAt });
};

export async function scheduleSend(
  accountId: string,
  draft: Draft,
  answeredId: number | null,
  attachments: AttachmentInput[],
  sendAt: number,
): Promise<number> {
  if (draft.encrypt) throw new MockError("Un message à chiffrer ne peut pas être programmé : envoyez-le maintenant.");
  const list = readScheduled();
  const id = Math.max(0, ...list.map((s) => s.id)) + 1;
  writeScheduled([...list, { id, sendAt, message: { accountId, draft, attachments, answeredId, draftId: null, window: "" } }], sendAt);
  return id;
}

export async function scheduledList(): Promise<ScheduledItem[]> {
  return readScheduled()
    .sort((a, b) => a.sendAt - b.sendAt)
    .map((s) => ({ id: s.id, accountId: s.message.accountId, sendAt: s.sendAt, subject: s.message.draft.subject, to: s.message.draft.to }));
}

export async function unschedule(id: number): Promise<ReturnedMessage | null> {
  const list = readScheduled();
  const found = list.find((s) => s.id === id);
  writeScheduled(list.filter((s) => s.id !== id));
  return found?.message ?? null;
}

/** Envoi immédiat d'un message programmé de la maquette : annoncé comme un envoi ordinaire. */
export async function sendScheduledNow(id: number): Promise<boolean> {
  const message = await unschedule(id);
  if (!message) return false;
  await sendMessage(message.accountId, message.draft, message.answeredId, message.attachments, null);
  return true;
}

/** Canal des annulations d'envoi de la maquette (lot W1), à part de celui des événements. */
const HELD_CHANNEL = "librix-demo-held";

/** Annule un envoi retenu de la maquette (sans effet s'il est déjà parti). */
export async function cancelSend(sendKey: string): Promise<boolean> {
  if (typeof BroadcastChannel === "undefined") return false;
  const channel = new BroadcastChannel(HELD_CHANNEL);
  channel.postMessage(sendKey);
  channel.close();
  return true;
}

// ---------------------------------------------------------------- brouillons et recherche

/**
 * Tests de l'interface (lot E5b) : brouillons présents « sur le serveur », gardés
 * dans le stockage partagé par les fenêtres de l'aperçu, et lenteur réglable du
 * serveur (`librix.demo.lenteur`, en millisecondes).
 */
const SERVER_DRAFTS = "librix.demo.brouillons";
function serverDrafts(change: (ids: number[]) => number[]) {
  try {
    const ids = JSON.parse(localStorage.getItem(SERVER_DRAFTS) ?? "[]") as number[];
    localStorage.setItem(SERVER_DRAFTS, JSON.stringify(change(ids)));
  } catch {
    // stockage indisponible : rien à noter
  }
}
function slowness(): number {
  try {
    return Number(localStorage.getItem("librix.demo.lenteur") ?? 0) || 0;
  } catch {
    return 0;
  }
}

export async function saveDraft(accountId: string, draft: Draft, replace: number | null): Promise<SavedDraft> {
  const folder = folders.find((f) => f.accountId === accountId && f.role === "drafts");
  if (!folder) throw new MockError("Aucun dossier « Brouillons » sur ce compte.");
  const wait = slowness();
  if (wait > 0) await new Promise((r) => setTimeout(r, wait));
  if (replace !== null) messages.delete(replace);
  const account = accounts.find((a) => a.id === accountId)!;
  const id = nextId++;
  messages.set(id, {
    id, folderId: folder.id, accountId, fromName: account.name, fromEmail: account.email,
    subject: draft.subject || "(sans objet)",
    preview: stripTags(draft.html, " ").replace(/\s+/g, " ").trim().slice(0, 140),
    date: Math.floor(Date.now() / 1000), flags: { seen: true, flagged: false, answered: false, keywords: [] }, hasAttachments: false,
    to: draft.to.join(", "), bodyHtml: draft.html, toList: draft.to, ccList: draft.cc, replyTo: [],
    messageId: `<draft-${id}@example.com>`, references: draft.references ?? "", attachments: [], imagesAllowed: false,
    bodySimple: draft.html,
    bodyText: stripTags(draft.html),
  });
  drafts.set(id, { draft, accountId });
  serverDrafts((ids) => [...ids.filter((x) => x !== replace), id]);
  return { id, folderId: folder.id };
}

const drafts = new Map<number, { draft: Draft; accountId: string }>();

export async function discardDraft(id: number) {
  messages.delete(id);
  drafts.delete(id);
  serverDrafts((ids) => ids.filter((x) => x !== id));
}

export async function openDraft(id: number): Promise<DraftContent> {
  const m = messages.get(id);
  if (!m) throw new MockError(`introuvable : brouillon #${id}`);
  const saved = drafts.get(id);
  return {
    id,
    accountId: m.accountId,
    to: (saved?.draft.to ?? m.toList).join("; "),
    cc: (saved?.draft.cc ?? m.ccList).join("; "),
    bcc: (saved?.draft.bcc ?? []).join("; "),
    subject: m.subject === "(sans objet)" ? "" : m.subject,
    html: m.bodyHtml,
    plainText: saved?.draft.plainText ?? false,
    inReplyTo: saved?.draft.inReplyTo ?? null,
    references: saved?.draft.references ?? null,
    attachments: [],
  };
}

export async function search(query: string): Promise<MessageSummary[]> {
  // Étiquettes (lot ET) : `étiquette:mot-clé`, comme le backend.
  const labels: string[] = [];
  const q = query
    .replace(/(^|\s)(?:étiquette|etiquette|label|tag):(\S+)/giu, (_, lead: string, key: string) => {
      labels.push(key.toLowerCase());
      return lead;
    })
    .trim()
    .toLowerCase();
  if (q.length < 2 && labels.length === 0) return [];
  return [...messages.values()]
    .filter((m) => labels.every((l) => m.flags.keywords.some((k) => k.toLowerCase() === l)))
    .filter((m) => q === "" || [m.subject, m.fromName, m.fromEmail, m.preview, m.bodyHtml].some((s) => s.toLowerCase().includes(q)))
    .sort((a, b) => b.date - a.date)
    .map(summary);
}

/** Résultats rendus au plus par la recherche sur les serveurs (`SEARCH_MAX` du backend). */
const SERVER_SEARCH_MAX = 300;

/** Recherche sur les serveurs : les plus récents seulement, comme le backend. */
export async function searchServer(query: string): Promise<SearchReport> {
  const results = await search(query);
  return { results: results.slice(0, SERVER_SEARCH_MAX), errors: [], unfinished: 0, unfinishedUncached: 0 };
}

/** Messages par page de la recherche dans le cache (`SEARCH_PAGE` du backend). */
const SEARCH_PAGE = 200;

/**
 * Recherche dans le cache, par pages (lot VT3), comme le backend : plus
 * récents d'abord, puis par identifiant à date égale. Messages sans contenu
 * simulés pour les tests (`librix.demo.sansCorps`).
 */
export async function searchPage(query: string, after: SearchCursor | null): Promise<LocalSearch> {
  const all = (await search(query)).sort((a, b) => b.date - a.date || b.id - a.id);
  const rest = after ? all.filter((m) => m.date < after.date || (m.date === after.date && m.id < after.row)) : all;
  const results = rest.slice(0, SEARCH_PAGE);
  const last = results[results.length - 1];
  let withoutBody = 0;
  try {
    withoutBody = after ? 0 : Number(localStorage.getItem("librix.demo.sansCorps") ?? 0) || 0;
  } catch {
    withoutBody = 0;
  }
  return { results, next: rest.length > SEARCH_PAGE && last ? { date: last.date, row: last.id } : null, withoutBody };
}

/** Dossier d'origine des messages mis dans « Éléments supprimés » (« Restaurer »). */
const trashOrigins = new Map<number, string>();

export async function moveToRole(ids: number[], role: FolderRole): Promise<MoveReport> {
  const total: MoveReport = { moved: [], failed: [], sameAccount: 0, crossAccount: 0 };
  for (const id of ids) {
    const m = messages.get(id);
    const target = m && folders.find((f) => f.accountId === m.accountId && f.role === role);
    if (!target) { total.failed.push({ id, reason: "dossier cible introuvable" }); continue; }
    if (role === "trash" && m.folderId !== target.id) trashOrigins.set(id, m.folderId);
    const r = await moveMessages([id], target.id);
    total.moved.push(...r.moved);
    total.failed.push(...r.failed);
    total.sameAccount += r.sameAccount;
    total.crossAccount += r.crossAccount;
  }
  return total;
}

/** Aperçu navigateur : une version plus récente seulement avec `?nouvelle-version` (lot T, parcours de la fenêtre). */
export async function checkUpdate(): Promise<NewVersion | null> {
  return new URLSearchParams(window.location.search).has("nouvelle-version")
    ? { version: "9.9.9", url: "https://example.org/librixmail" }
    : null;
}

export async function restoreMessages(ids: number[]): Promise<RestoreReport> {
  const report: MoveReport = { moved: [], failed: [], sameAccount: 0, crossAccount: 0 };
  let toInbox = 0;
  for (const id of ids) {
    const m = messages.get(id);
    if (!m || folders.find((f) => f.id === m.folderId)?.role !== "trash") {
      throw new MockError("Seuls les éléments supprimés peuvent être restaurés.");
    }
    let target = trashOrigins.get(id);
    if (!target || !folders.some((f) => f.id === target)) {
      target = folders.find((f) => f.accountId === m.accountId && f.role === "inbox")?.id;
      toInbox++;
    }
    if (!target) { report.failed.push({ id, reason: "dossier cible introuvable" }); continue; }
    const r = await moveMessages([id], target);
    trashOrigins.delete(id);
    report.moved.push(...r.moved);
    report.failed.push(...r.failed);
    report.sameAccount += r.sameAccount;
  }
  return { report, toInbox };
}

// ---------------------------------------------------------------- contacts et agenda

const collections: PimCollection[] = [
  { account: "local", url: "local:contacts", kind: "contacts", name: "Sur cet ordinateur", color: "#6b7280" },
  { account: "local", url: "local:calendar", kind: "calendar", name: "Sur cet ordinateur", color: "#6b7280" },
  { account: "pro", url: "https://dav.example.fr/cal/pro/", kind: "calendar", name: "Agenda pro", color: "#0f6cbd", components: "VEVENT VTODO" },
  // Liste de tâches seulement (lot TA) : pas proposée pour les rendez-vous.
  { account: "pro", url: "https://dav.example.fr/cal/taches/", kind: "calendar", name: "Tâches pro", color: "#ca5010", components: "VTODO" },
];

let contactList: Contact[] = [
  { id: "local|1", source: "local", uid: "1", name: "Marie Dupont", emails: ["marie.dupont@example.com"], phones: ["06 12 34 56 78"], organization: "", note: "" },
  { id: "local|2", source: "local", uid: "2", name: "Sophie Bernard", emails: ["s.bernard@client-a.example.com"], phones: ["01 23 45 67 89"], organization: "Client A", note: "Responsable du projet de migration CI/CD" },
  { id: "local|3", source: "local", uid: "3", name: "Julien Petit", emails: ["julien.petit@client-b.example.com"], phones: [], organization: "Client B", note: "" },
  // Groupe (lot GR) : deux membres du carnet et une adresse seule.
  { id: "local|g1", source: "local", uid: "g1", name: "Équipe projet", emails: [], phones: [], organization: "", note: "", group: true, members: ["2", "3", "mailto:pmo@client-a.example.com"] },
];

/** Date-heure locale au format iCalendar (sans fuseau). */
function wall(daysFromToday: number, hour: number, minute = 0): string {
  const d = new Date();
  d.setDate(d.getDate() + daysFromToday);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}T${p(hour)}${p(minute)}00`;
}

function day(daysFromToday: number): string {
  return wall(daysFromToday, 0).slice(0, 8);
}

const base = { location: "", description: "", duration: "", exdates: [] as string[], recurrenceId: "", organizer: "", rrule: "" };
let eventList: CalEvent[] = [
  { ...base, id: "local|e1", source: "local", calendar: "local:calendar", uid: "e1", summary: "Point d'avancement CI/CD", location: "Visio", start: { value: wall(0, 10), tzid: "Europe/Paris" }, end: { value: wall(0, 11), tzid: "Europe/Paris" }, allDay: false },
  { ...base, id: "local|e2", source: "pro", calendar: "https://dav.example.fr/cal/pro/", uid: "e2", summary: "Réunion d'équipe", start: { value: wall(-3, 9, 30), tzid: "Europe/Paris" }, end: { value: wall(-3, 10, 30), tzid: "Europe/Paris" }, allDay: false, rrule: "FREQ=WEEKLY" },
  { ...base, id: "local|e3", source: "local", calendar: "local:calendar", uid: "e3", summary: "Déjeuner avec Marie", location: "Le Bistrot", start: { value: wall(1, 12, 30), tzid: "" }, end: { value: wall(1, 14), tzid: "" }, allDay: false },
  { ...base, id: "local|e4", source: "local", calendar: "local:calendar", uid: "e4", summary: "Audit d'architecture", start: { value: wall(2, 14), tzid: "" }, end: { value: wall(2, 17), tzid: "" }, allDay: false },
  { ...base, id: "local|e5", source: "local", calendar: "local:calendar", uid: "e5", summary: "Congés", start: { value: day(3), tzid: "" }, end: { value: day(5), tzid: "" }, allDay: true },
  { ...base, id: "local|e6", source: "pro", calendar: "https://dav.example.fr/cal/pro/", uid: "e6", summary: "Appel client B", start: { value: wall(2, 15), tzid: "" }, end: { value: wall(2, 16), tzid: "" }, allDay: false },
  // Plus de 24 h, à heures fixes (corpus F4) : ne devient jamais « toute la journée ».
  { ...base, id: "local|e7", source: "local", calendar: "local:calendar", uid: "e7", summary: "Conférence DevOps", location: "Lyon", start: { value: wall(0, 9), tzid: "Europe/Paris" }, end: { value: wall(2, 17), tzid: "Europe/Paris" }, allDay: false },
];

export const pimCollections = () => delay(collections);
export const contacts = () => delay(contactList);
export const events = () => delay(eventList);

export async function saveContact(contact: Contact, collection: string): Promise<Contact> {
  const account = collections.find((c) => c.url === collection)?.account ?? "local";
  const saved = { ...contact, uid: contact.uid || String(Date.now()), source: account };
  saved.id = contact.id || `${account}|${saved.uid}`;
  contactList = [...contactList.filter((c) => c.id !== saved.id), saved];
  return saved;
}

export async function saveEvent(event: CalEvent, collection: string): Promise<CalEvent> {
  const account = collections.find((c) => c.url === collection)?.account ?? "local";
  const saved = { ...event, uid: event.uid || String(Date.now()), source: account, calendar: collection };
  saved.id = event.id || `${account}|${saved.uid}`;
  eventList = [...eventList.filter((e) => e.id !== saved.id), saved];
  return saved;
}

const taskBase = { description: "", completedAt: "", priority: 0, recurring: false, due: { value: "", tzid: "" } };
let taskList: Task[] = [
  { ...taskBase, id: "pro|t1", source: "pro", calendar: "https://dav.example.fr/cal/taches/", uid: "t1", summary: "Envoyer le devis à Julien", due: { value: day(1), tzid: "" }, completed: false, priority: 1 },
  { ...taskBase, id: "pro|t2", source: "pro", calendar: "https://dav.example.fr/cal/taches/", uid: "t2", summary: "Relire le cahier des charges", completed: false },
  { ...taskBase, id: "pro|t3", source: "pro", calendar: "https://dav.example.fr/cal/taches/", uid: "t3", summary: "Réserver la salle", completed: true, completedAt: "20261120T100000Z" },
];

export const tasks = () => delay(taskList);

export async function saveTask(task: Task, collection: string): Promise<Task> {
  const account = collections.find((c) => c.url === collection)?.account ?? "local";
  const uid = task.uid || `${Date.now()}@librixmail`;
  const saved: Task = { ...task, uid, source: account, calendar: collection, id: task.id || `${account}|${uid}` };
  if (saved.completed && !saved.completedAt) saved.completedAt = new Date().toISOString().replace(/[-:]/g, "").replace(/\.\d+/, "");
  if (!saved.completed) saved.completedAt = "";
  taskList = [...taskList.filter((t) => t.id !== saved.id), saved];
  return structuredClone(saved);
}

export async function pimDelete(id: string) {
  contactList = contactList.filter((c) => c.id !== id);
  eventList = eventList.filter((e) => e.id !== id);
  taskList = taskList.filter((t) => t.id !== id);
}

/** Adresses écartées de la complétion (lot J13). */
const forgotten = new Set<string>();

/** Comme le backend (lot J13) : contacts, puis destinataires des messages envoyés. */
export async function suggest(query: string): Promise<Suggestion[]> {
  const q = query.trim().toLowerCase();
  if (!q) return [];
  const out: Suggestion[] = [];
  // Groupes (lot GR) : proposés par leur nom, avec les adresses de leurs membres.
  for (const g of contactList.filter((c) => c.group && c.name.toLowerCase().includes(q))) {
    const { emails, missing } = groupAddresses(g, contactList);
    out.push({ name: g.name, email: "", contact: true, group: true, members: emails, missing });
  }
  for (const c of contactList)
    for (const e of c.emails)
      if (c.name.toLowerCase().includes(q) || e.toLowerCase().includes(q)) out.push({ name: c.name, email: e, contact: true });
  const sent = folders.filter((f) => f.role === "sent").map((f) => f.id);
  for (const m of messages.values())
    for (const email of sent.includes(m.folderId) ? [...m.toList, ...m.ccList] : [])
      if (email.toLowerCase().includes(q) && !forgotten.has(email.toLowerCase()) && !out.some((s) => s.email === email))
        out.push({ name: "", email, contact: false });
  return out.slice(0, 8);
}

export async function forgetAddress(email: string): Promise<void> {
  forgotten.add(email.trim().toLowerCase());
}

/** Conversations (lot U2), approchées par l'objet sans « Re: » ni « TR: » : le vrai calcul est dans le backend. */
export function folderConversations(folderId: string): Promise<FolderConversations> {
  const base = (s: string) => s.replace(/^(?:\s*(?:re|fwd?|tr)\s*:)+/i, "").trim().toLowerCase();
  const accountId = folderId.split(":")[0];
  const sentId = folders.find((f) => f.accountId === accountId && f.role === "sent")?.id;
  const keys = new Map<string, number>();
  const conversation: Record<string, number> = {};
  const inFolder = [...messages.values()].filter((m) => m.folderId === folderId);
  for (const m of inFolder) {
    const k = base(m.subject);
    if (!keys.has(k)) keys.set(k, keys.size);
    conversation[String(m.id)] = keys.get(k)!;
  }
  const sent =
    sentId && sentId !== folderId
      ? [...messages.values()]
          .filter((m) => m.folderId === sentId && keys.has(base(m.subject)))
          .map((m) => ({ conversation: keys.get(base(m.subject))!, message: summary(m) }))
      : [];
  return delay({ conversation, sent });
}

// ---------------------------------------------------------- aperçu (lot AP)

/** Image d'exemple : damier bleu et blanc de 48 × 32 pixels. */
const SAMPLE_PNG =
  "iVBORw0KGgoAAAANSUhEUgAAADAAAAAgCAIAAADbtmxLAAAAQ0lEQVR42u3WsQ0AIAgEQCZxXhd1Dl1ASmPxRyg/4SqgxlzX3k29zhcQEFAc6NfgLg8EBJQHsqmBgID8Q04HEFA46AB1SpjE+701cAAAAABJRU5ErkJggg==";

/** PDF d'exemple d'une page, avec une ligne de texte. */
function samplePdf(): ArrayBuffer {
  const content = "BT /F1 24 Tf 72 720 Td (Cahier des charges) Tj ET";
  const objects = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    `<< /Length ${content.length} >>\nstream\n${content}\nendstream`,
  ];
  let out = "%PDF-1.4\n";
  const offsets: number[] = [];
  objects.forEach((o, i) => {
    offsets.push(out.length);
    out += `${i + 1} 0 obj\n${o}\nendobj\n`;
  });
  const xref = out.length;
  out += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`;
  out += offsets.map((o) => `${String(o).padStart(10, "0")} 00000 n \n`).join("");
  out += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return new TextEncoder().encode(out).buffer as ArrayBuffer;
}

/** Octets d'une pièce jointe de démonstration (fenêtre d'aperçu). */
export function previewAttachment(id: number, index: number): ArrayBuffer {
  const a = messages.get(id)?.attachments.find((x) => x.index === index);
  if (a?.name.endsWith(".pdf")) return samplePdf();
  if (a?.name.endsWith(".png")) return Uint8Array.from(atob(SAMPLE_PNG), (c) => c.charCodeAt(0)).buffer as ArrayBuffer;
  throw new MockError(desktopOnly);
}

// ---------------------------------------------------------- absence (lot AB)

/** Absence de la maquette : le compte pro a un serveur Sieve ; pour le compte perso, Librix Mail répond lui-même (lot AC). */
const absences = new Map<string, AbsenceState>();

const NO_ABSENCE: Absence = { enabled: false, subject: "", message: "", start: "", end: "", contactsOnly: false, days: 7, previous: "" };

export function absenceGet(accountId: string): AbsenceState {
  const byApp = accountId !== "pro";
  return (
    absences.get(accountId) ?? {
      available: true,
      reason: byApp ? "Le serveur imap.example.com ne propose pas de réponse d'absence (ManageSieve)." : "",
      absence: NO_ABSENCE,
      active: false,
      otherActive: "",
      responder: byApp ? "app" : "sieve",
      replied: byApp ? [{ email: "marie@example.com", name: "Marie Durand", at: 1_764_000_000 }] : [],
    }
  );
}

export function absenceSet(accountId: string, absence: Absence, mode: AbsenceMode): AbsenceState {
  void mode;
  if (absence.enabled && !absence.message.trim()) throw new MockError("Écrivez le message envoyé en réponse.");
  const before = absenceGet(accountId);
  const state: AbsenceState = { ...before, absence: { ...absence, previous: "" }, active: absence.enabled, otherActive: "" };
  absences.set(accountId, state);
  return state;
}

/**
 * Connexion Outlook.com de l'aperçu (lot MS2) : aucune, sauf pour les tests
 * (`librix.demo.oauth` : `account`, compte connecté avec son ID ; `lastUsed`,
 * dernier ID utilisé proposé).
 */
const DEMO_CLIENT_ID = "1a2b3c4d-0000-4000-8000-00000000abcd";

function demoOauth(): string {
  try {
    return localStorage.getItem("librix.demo.oauth") ?? "";
  } catch {
    return "";
  }
}

export async function oauthStatus(_email: string): Promise<OAuthStatus> {
  const origin = demoOauth();
  if (origin !== "account" && origin !== "lastUsed") return { signedIn: false, hasClientId: false, clientId: "", clientOrigin: null };
  return { signedIn: origin === "account", hasClientId: true, clientId: DEMO_CLIENT_ID, clientOrigin: origin };
}

export async function oauthForgetClientId(email: string): Promise<OAuthStatus> {
  // Le compte connecté garde son ID ; seule la proposition est oubliée.
  if (demoOauth() === "lastUsed") localStorage.removeItem("librix.demo.oauth");
  return oauthStatus(email);
}

// ---------------------------------------------------------------- indésirables (lots SP1 à SP3)

/** Signalements appris par le filtre de l'aperçu, par message. */
const junkLearned = new Map<number, boolean>();

/** Comme le backend : apprend, pose les mots-clés, crée le dossier des indésirables au besoin, déplace. */
/** Place actuelle d'un message signalé (le backend, lui, le retrouve par son Message-ID). */
const junkPlace = new Map<number, number>();

export async function reportJunk(ids: number[], junk: boolean): Promise<JunkReport> {
  const total: JunkReport = { moved: [], failed: [], sameAccount: 0, crossAccount: 0, undo: [] };
  for (const id of ids) {
    const m = messages.get(id);
    if (!m) continue;
    const entry: JunkUndo = { id, account: m.accountId, key: String(id), messageId: null, from: m.folderId, to: null, junk };
    total.undo.push(entry);
    junkLearned.set(id, junk);
    m.flags.keywords = m.flags.keywords.filter((k) => !["$junk", "$notjunk", "$librixjunk"].includes(k.toLowerCase()));
    m.flags.keywords.push(junk ? "$Junk" : "$NotJunk");
    const role = folders.find((f) => f.id === m.folderId)?.role;
    const moves = junk ? role !== "junk" : role === "junk";
    if (!moves) continue;
    if (junk && !folders.some((f) => f.accountId === m.accountId && f.role === "junk")) addFolder(m.accountId, "Junk", "junk");
    const target = folders.find((f) => f.accountId === m.accountId && f.role === (junk ? "junk" : "inbox"));
    if (!target) continue;
    const r = await moveMessages([id], target.id);
    junkLearned.delete(id);
    for (const moved of r.moved) {
      junkLearned.set(moved.newId, junk);
      junkPlace.set(id, moved.newId);
      entry.to = target.id;
    }
    total.moved.push(...r.moved);
    total.failed.push(...r.failed);
    total.sameAccount += r.sameAccount;
  }
  return total;
}

export async function undoJunk(undo: JunkUndo[]): Promise<MoveReport> {
  const total: MoveReport = { moved: [], failed: [], sameAccount: 0, crossAccount: 0 };
  for (const entry of undo) {
    const id = entry.to ? junkPlace.get(entry.id) : entry.id;
    junkPlace.delete(entry.id);
    const m = id === undefined ? undefined : messages.get(id);
    if (id === undefined || !m) {
      total.failed.push({ id: entry.id, reason: "Message introuvable dans le dossier où il a été rangé." });
      continue;
    }
    junkLearned.delete(id);
    m.flags.keywords = m.flags.keywords.filter((k) => !["$junk", "$notjunk"].includes(k.toLowerCase()));
    if (!entry.to) continue;
    const r = await moveMessages([id], entry.from);
    total.moved.push(...r.moved);
    total.failed.push(...r.failed);
    total.sameAccount += r.sameAccount;
  }
  return total;
}

export async function junkStatus(): Promise<JunkStatus> {
  const learned = [...junkLearned.values()];
  const spam = learned.filter(Boolean).length;
  const ham = learned.length - spam;
  return { spam, ham, needed: 20, ready: spam >= 20 && ham >= 20 };
}

/** Accès MCP (lot MCP1) : réservé à l'application de bureau. */
export async function mcpStatus(): Promise<McpStatus> {
  return {
    enabled: false,
    accounts: [],
    drafts: false,
    unsupported: desktopOnly,
    vibeFound: false,
    configFile: "",
    declared: false,
    problem: "",
  };
}

export async function junkForget(): Promise<JunkStatus> {
  junkLearned.clear();
  return junkStatus();
}

/** Comme le backend : les dossiers d'indésirables comme indésirables, les messages lus
 *  des boîtes de réception comme légitimes ; un signalement n'est jamais repris. */
export async function junkBootstrap(): Promise<JunkStatus> {
  for (const [id, m] of messages) {
    if (junkLearned.has(id)) continue;
    const role = folders.find((f) => f.id === m.folderId)?.role;
    if (role === "junk") junkLearned.set(id, true);
    else if (role === "inbox" && m.flags.seen) junkLearned.set(id, false);
  }
  return junkStatus();
}

/** Tri automatique de l'aperçu : rien (le filtre statistique est dans le backend). */
export async function junkSort(_ids: number[], _sensitivity: JunkSensitivity, _excluded: string[]): Promise<JunkSortReport> {
  return { classified: [], report: { moved: [], failed: [], sameAccount: 0, crossAccount: 0 } };
}
