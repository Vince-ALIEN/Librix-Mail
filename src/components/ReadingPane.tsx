import {
  Avatar,
  Button,
  Checkbox,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Menu,
  MenuItemRadio,
  MenuList,
  MenuPopover,
  MenuTrigger,
} from "@fluentui/react-components";
import { LibrixSpinner } from "./LibrixSpinner";
import { Icon } from "../icons";
import { cloneElement, isValidElement, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { mailboxEntry, mailtoDraft } from "../compose";
import { api } from "../api";
import { fileSize, hasRemoteImages, longDate, wrapBody, wrapText } from "../format";
import { useThemeName } from "../theme-names";
import { saveGeneral, useGeneral, type BodyMode } from "../general";
import { needsViews, withViews } from "../body-views";
import { linkRequest, prepareLinks } from "../links";
import { preparedPage } from "../safe-html";
import { LINK_FOCUS_STYLE, linkAddress, messageLinks, nextLinkIndex } from "../link-nav";
import { isZoneKey } from "../zones";
import { addPrintHead } from "../print";
import { FOLDED_RECIPIENTS, recipients, type Person } from "../recipients";
import type { ImagesTrust } from "../images-trust";
import { isWindowKey, shortcutFor } from "../shortcuts";
import { onLinkRequest, openComposeWindow } from "../windows";
import { canPreview } from "../preview";
import { ContextMenu, menuTriggers, type ContextMenuItem } from "./ContextMenu";
import type { Attendee, AttachmentInfo, CalEvent, InvitationAnswer, Message, MyAddress } from "../types";
import { FileTypeIcon } from "./FileTypeIcon";
import { SignatureBar } from "./SignatureBar";
import { notExamined, signatureOf } from "../signature";
import { canAnswer, eventWhen, invitationOf, planInvitation, type InvitationKind } from "../invitation";
import { AnswerAs, GuestList } from "./Guests";
import { t } from "../i18n";
import { ActionButtons } from "./ActionButtons";

interface Props {
  message: Message | null;
  loading: boolean;
  selectionCount: number;
  /** Barre d'actions affichée en tête du volet. */
  toolbar: ReactNode;
  /** Conversation du message (lot U3), affichée sous l'objet. */
  thread?: ReactNode;
  /** Pastilles des étiquettes du message (lot ET), sous l'objet. */
  labels?: ReactNode;
  /** Bandeau de demande d'accusé de lecture (lot AR). */
  receipt?: ReactNode;
  /** Bandeau de désabonnement d'une liste (lot DS). */
  unsubscribe?: ReactNode;
  /** Bandeau « Classé indésirable par Librix Mail » (lot SP3). */
  junk?: ReactNode;
  /** Thème sombre : le corps du message suit (fond sombre, texte clair). */
  dark: boolean;
  onOpenAttachment: (message: Message, a: AttachmentInfo) => Promise<void>;
  /** Image ou PDF : aperçu dans sa propre fenêtre (lot AP), au lieu de l'application du système. */
  onPreviewAttachment?: (message: Message, a: AttachmentInfo) => Promise<void>;
  onSaveAttachments: (message: Message, list: AttachmentInfo[]) => Promise<void>;
  /** « Afficher les images » : téléchargées, intégrées et mémorisées pour ce message. */
  onShowImages: (message: Message) => Promise<void>;
  /** Images d'un expéditeur de confiance (lot IM) : voir `images-trust.ts`. */
  imagesTrust?: ImagesTrust;
  /** « Toujours pour cet expéditeur » : ajouté aux expéditeurs de confiance, images affichées. */
  onTrustSender?: (message: Message) => Promise<void>;
  /** Invitation (.ics) : l'appliquer à l'agenda (ajout, mise à jour ou retrait). */
  onAddInvitation?: (message: Message, a: AttachmentInfo) => Promise<void>;
  /**
   * Réponse à une invitation (lot H1) ; `send` : envoyée à l'organisateur ;
   * `asAccount` : autre compte invité qui répond (lot H1b).
   */
  onAnswerInvitation?: (message: Message, a: AttachmentInfo, answer: InvitationAnswer, send: boolean, asAccount?: string) => Promise<void>;
  /**
   * Signature S/MIME examinée de nouveau (lot D1). `quiet` : premier examen
   * d'un message gardé avant le lot D1, sans message d'erreur.
   */
  onCheckSignature?: (message: Message, quiet: boolean) => Promise<void>;
  /**
   * Ajouter l'expéditeur ou un destinataire aux contacts (fiche pré-remplie
   * dans la vue Contacts) ; absent dans une fenêtre de message.
   */
  onAddContact?: (p: Person) => void;
}

/** Texte de la barre d'invitation, et libellé du bouton s'il y a une action. */
function invitationText(kind: InvitationKind): { text: string; action?: string } {
  switch (kind) {
    case "add":
      return { text: t("Ce message contient une invitation."), action: t("Ajouter à l'agenda") };
    case "update":
      return { text: t("Cette invitation modifie un rendez-vous de votre agenda."), action: t("Mettre à jour l'agenda") };
    case "current":
      return { text: t("Ce rendez-vous est déjà dans votre agenda.") };
    case "outdated":
      return { text: t("Votre agenda contient une version plus récente de ce rendez-vous.") };
    case "cancel":
      return { text: t("Ce message annule un rendez-vous de votre agenda."), action: t("Retirer de l'agenda") };
    case "gone":
      return { text: t("Ce message annule un rendez-vous absent de votre agenda.") };
    default:
      return { text: t("Ce message contient une réponse à une invitation.") };
  }
}

/**
 * Barre d'invitation : ce que l'invitation propose dépend de sa méthode
 * (`REQUEST`, `CANCEL`, `REPLY`…) et de l'agenda (relecture du 12 novembre,
 * n° 7). Lecture impossible : l'ajout reste proposé (l'erreur s'affichera).
 */
function InvitationBar({
  message,
  ics,
  onApply,
  onAnswer,
}: {
  message: Message;
  ics: AttachmentInfo;
  onApply: (m: Message, a: AttachmentInfo) => Promise<void>;
  onAnswer?: (m: Message, a: AttachmentInfo, answer: InvitationAnswer, send: boolean, asAccount?: string) => Promise<void>;
}) {
  const [kind, setKind] = useState<InvitationKind | null>(null);
  /** Demande (`REQUEST`) à laquelle répondre (lot H1). */
  const [answerable, setAnswerable] = useState(false);
  /** Comptes qui peuvent répondre, avec la réponse déjà donnée à cette version. */
  const [addresses, setAddresses] = useState<MyAddress[]>([]);
  /** Compte qui répond : celui qui a reçu l'invitation, sauf choix (lot H1b). */
  const [asAccount, setAsAccount] = useState("");
  /** Rendez-vous de l'invitation, pour la carte. */
  const [event, setEvent] = useState<CalEvent | null>(null);
  /** Invités : ceux du rendez-vous de l'agenda s'il y est (tenus à jour par
   * l'organisateur), sinon ceux de l'invitation. */
  const [guests, setGuests] = useState<Attendee[]>([]);
  /** Envoyer la réponse à l'organisateur : choisi à chaque fois, coché par défaut. */
  const [send, setSend] = useState(true);
  const [round, setRound] = useState(0);
  const [busy, setBusy] = useState(false);
  /** Autre organisateur que celui de l'agenda (audit S6), et confirmation demandée. */
  const [otherOrganizer, setOtherOrganizer] = useState<{ theirs: string; ours: string } | null>(null);
  const [confirming, setConfirming] = useState(false);
  useEffect(() => {
    let alive = true;
    setKind(null);
    setConfirming(false);
    planInvitation(message, ics)
      .then((p) => {
        if (!alive) return;
        setKind(p.kind);
        setOtherOrganizer(p.otherOrganizer ?? null);
        const mine = p.invitation.addresses ?? [];
        setAnswerable(canAnswer(p) || mine.some((a) => a.answer));
        setAddresses(mine);
        setAsAccount((chosen) => (mine.some((a) => a.account === chosen) ? chosen : (mine[0]?.account ?? "")));
        setEvent(p.event);
        setGuests(p.existing?.attendees?.length ? p.existing.attendees : (p.event.attendees ?? []));
      })
      .catch(() => alive && setKind("add"));
    return () => {
      alive = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [message.id, ics.index, round]);
  if (!kind) return null;
  const { text, action } = invitationText(kind);
  const run = async (work: () => Promise<void>) => {
    setBusy(true);
    try {
      await work();
    } finally {
      setBusy(false);
      setRound((r) => r + 1);
    }
  };
  if (answerable && onAnswer && event) {
    const answers: [InvitationAnswer, string][] = [
      ["accepted", t("Oui")],
      ["tentative", t("Peut-être")],
      ["declined", t("Non")],
    ];
    const said: Record<InvitationAnswer, string> = {
      accepted: t("Vous avez accepté cette invitation."),
      tentative: t("Vous avez répondu « Peut-être » à cette invitation."),
      declined: t("Vous avez refusé cette invitation."),
    };
    const when = eventWhen(event);
    const me = addresses.find((a) => a.account === asAccount) ?? addresses[0];
    const answered = me?.answer ?? null;
    // Carte d'invitation, comme celles de Gmail et de Thunderbird : le
    // rendez-vous, l'état de la réponse, puis Oui, Peut-être, Non groupés ; la
    // réponse déjà donnée est mise en avant, les autres restent pour changer d'avis.
    return (
      <section className="invitation-card" aria-label={t("Invitation")}>
        <div className="invitation-head">
          <Icon name="calendar" />
          <div>
            <div className="invitation-title">{event.summary || t("(sans titre)")}</div>
            {when && <div className="invitation-when">{when}</div>}
          </div>
        </div>
        <dl className="invitation-details">
          {event.location && (
            <>
              <dt>{t("Lieu")}</dt>
              <dd>{event.location}</dd>
            </>
          )}
          {event.organizer && (
            <>
              <dt>{t("Organisateur")}</dt>
              <dd>{event.organizer}</dd>
            </>
          )}
          {guests.length > 0 && (
            <>
              <dt>{t("Invités")}</dt>
              <dd>
                <GuestList attendees={guests} mine={addresses} />
              </dd>
            </>
          )}
        </dl>
        <div className={answered ? `invitation-status answered-${answered}` : "invitation-status"}>
          {answered ? said[answered] : t("En attente de votre réponse")}
          {!answered && kind === "update" && <span className="invitation-note"> · {t("Cette invitation modifie un rendez-vous de votre agenda.")}</span>}
        </div>
        {otherOrganizer && <div className="invitation-warning">{organizerWarning(otherOrganizer)}</div>}
        <AnswerAs addresses={addresses} value={me?.account ?? ""} onChange={setAsAccount} disabled={busy} />
        <div className="invitation-actions">
          <span className="invitation-ask">{t("Participer ?")}</span>
          <div className="invitation-choices" role="group" aria-label={t("Votre réponse")}>
            {answers.map(([answer, label]) => (
              <Button
                key={answer}
                size="small"
                shape="circular"
                appearance={answer === answered ? "primary" : "outline"}
                aria-pressed={answer === answered}
                disabled={busy}
                onClick={() => run(() => onAnswer(message, ics, answer, send, me && me.account !== message.accountId ? me.account : undefined))}
              >
                {label}
              </Button>
            ))}
          </div>
          {busy && <LibrixSpinner size={16} aria-label={t("Enregistrement…")} />}
        </div>
        <Checkbox label={t("Envoyer la réponse à l'organisateur")} checked={send} disabled={busy} onChange={(_, d) => setSend(d.checked === true)} />
      </section>
    );
  }
  return (
    <div className="invitation-bar" role="status">
      <Icon name="calendar" />
      <span>
        {text}
        {otherOrganizer && <span className="invitation-warning"> {organizerWarning(otherOrganizer)}</span>}
      </span>
      {action && (
        <Button
          size="small"
          appearance="primary"
          disabled={busy}
          icon={busy ? <LibrixSpinner size={16} /> : undefined}
          onClick={async () => {
            // Autre organisateur : un premier clic ne fait que demander confirmation.
            if (otherOrganizer && !confirming) {
              setConfirming(true);
              return;
            }
            setBusy(true);
            try {
              await onApply(message, ics);
            } finally {
              setBusy(false);
              setRound((r) => r + 1);
            }
          }}
        >
          {otherOrganizer && confirming ? t("Confirmer quand même") : action}
        </Button>
      )}
    </div>
  );
}

/** Avertissement d'une invitation venue d'un autre organisateur (audit S6). */
function organizerWarning(o: { theirs: string; ours: string }): string {
  return t(
    "Attention : envoyé au nom de {theirs}, alors que l'organisateur de ce rendez-vous dans votre agenda est {ours}.",
    o,
  );
}

/** Un destinataire : son nom, l'adresse au survol et pour les lecteurs d'écran. */
/** Ouvre le menu d'une personne (expéditeur ou destinataire) à cet endroit. */
type PersonMenu = (p: Person, x: number, y: number) => void;

/**
 * Nom d'une personne, qui ouvre son menu au clic, au clic droit ou à la
 * touche Menu (« Ajouter aux contacts », « Écrire à », « Copier l'adresse »).
 */
function PersonName({ p, onMenu, children }: { p: Person; onMenu: PersonMenu; children?: ReactNode }) {
  const triggers = menuTriggers((x, y) => onMenu(p, x, y));
  return (
    <button
      type="button"
      className="recipient person-button"
      title={p.email}
      aria-haspopup="menu"
      onClick={(e) => {
        const box = e.currentTarget.getBoundingClientRect();
        onMenu(p, box.left, box.bottom + 2);
      }}
      {...triggers}
    >
      {children ?? (
        <>
          {p.name}
          {p.name !== p.email && <span className="lx-sr-only"> &lt;{p.email}&gt;</span>}
        </>
      )}
    </button>
  );
}

/**
 * « À » et « Cc » du message (lot DT) : tous les destinataires, repliés en
 * « et n autres » au-delà de quelques noms. Avant, seul le premier « À »
 * était montré : on pouvait croire répondre à une personne et écrire à tous.
 */
function RecipientLines({ message, onMenu }: { message: Message; onMenu: PersonMenu }) {
  const [open, setOpen] = useState(false);
  const { to, cc } = recipients(message);
  const total = to.length + cc.length;
  const foldable = total > FOLDED_RECIPIENTS + 1;
  let room = foldable && !open ? FOLDED_RECIPIENTS : total;
  const take = (list: Person[]) => {
    const shown = list.slice(0, Math.max(0, room));
    room -= shown.length;
    return shown;
  };
  const shownTo = take(to);
  const shownCc = take(cc);
  const hidden = total - shownTo.length - shownCc.length;
  const names = (list: Person[]) =>
    list.map((p, i) => (
      <span key={`${p.email}-${i}`}>
        {i > 0 && ", "}
        <PersonName p={p} onMenu={onMenu} />
      </span>
    ));
  const toggle = foldable && (
    <Button size="small" appearance="transparent" className="recipients-toggle" aria-expanded={open} onClick={() => setOpen(!open)}>
      {open ? t("Moins de destinataires") : t("et {n} autres", { n: hidden })}
    </Button>
  );
  return (
    <div className="muted reading-recipients">
      {shownTo.length > 0 && (
        <div>
          {t("À :")} {names(shownTo)}
          {shownCc.length === 0 && toggle}
        </div>
      )}
      {shownCc.length > 0 && (
        <div>
          {t("Cc :")} {names(shownCc)}
          {toggle}
        </div>
      )}
      {shownTo.length === 0 && shownCc.length === 0 && toggle}
    </div>
  );
}

export function ReadingPane({
  message,
  loading,
  selectionCount,
  toolbar,
  thread,
  labels,
  receipt,
  unsubscribe,
  junk,
  dark,
  onOpenAttachment,
  onPreviewAttachment,
  onSaveAttachments,
  onShowImages,
  imagesTrust = "none",
  onTrustSender,
  onAddInvitation,
  onAnswerInvitation,
  onCheckSignature,
  onAddContact,
}: Props) {
  const { bodyMode } = useGeneral(); // redessine aussi si le format de date change
  /** Lien trompeur en attente de confirmation. */
  const [suspect, setSuspect] = useState<{ url: string; shown: string; real: string } | null>(null);
  const accountRef = useRef<string | null>(null);
  accountRef.current = message?.accountId ?? null;
  /** Menu d'une personne du message (expéditeur ou destinataire). */
  const [personMenu, setPersonMenu] = useState<{ p: Person; x: number; y: number } | null>(null);
  const openPersonMenu: PersonMenu = (p, x, y) => setPersonMenu({ p, x, y });
  const personItems = (p: Person): ContextMenuItem[] => {
    // Nom entre guillemets s'il contient un séparateur : « Marie, x@y.fr » ne fait pas deux destinataires.
    const named = mailboxEntry(p.name, p.email);
    const items: ContextMenuItem[] = [];
    if (onAddContact) items.push({ label: t("Ajouter aux contacts"), icon: <Icon name="contact-add" />, onClick: () => onAddContact(p) });
    items.push(
      {
        label: t("Écrire à {name}", { name: p.name || p.email }),
        icon: <Icon name="compose" />,
        disabled: !accountRef.current,
        onClick: () => {
          if (accountRef.current) void openComposeWindow(mailtoDraft(accountRef.current, { to: named, cc: "", subject: "", body: "" }));
        },
      },
      { label: t("Copier l'adresse"), icon: <Icon name="address" />, onClick: () => void navigator.clipboard.writeText(p.email) },
    );
    return items;
  };

  // Clic sur un lien réécrit (lien trompeur, mailto:) : renvoyé par le
  // backend à cette fenêtre (voir src/links.ts).
  useEffect(
    () =>
      onLinkRequest((raw) => {
        const action = linkRequest(raw);
        if (action.kind === "confirm") setSuspect(action);
        else if (action.kind === "mailto" && accountRef.current) {
          void openComposeWindow(mailtoDraft(accountRef.current, action));
        }
      }),
    [],
  );

  // Message gardé avant le lot D1 : sa signature est examinée une fois, en
  // arrière-plan (seul un message annoncé signé est téléchargé de nouveau).
  const examine = message && onCheckSignature && notExamined(message) ? message : null;
  useEffect(() => {
    if (examine && onCheckSignature) void onCheckSignature(examine, true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [examine?.id]);

  /**
   * Page du corps, liens réécrits pour s'ouvrir hors du volet (lot 4b) avant
   * l'affichage (audit S2) : aucun lien d'origine n'est cliquable, même un
   * instant. Pas de seconde passe au chargement : `linkAction` désactive les
   * liens internes, elle casserait les liens suspects et `mailto` déjà réécrits.
   */
  // Corps nettoyé et texte demandés seulement pour les modes qui les
  // affichent (audit P7) ; l'ancien message n'est jamais montré à la place.
  const needs = !!message && needsViews(message, bodyMode);
  const [viewed, setViewed] = useState<{ of: Message; shown: Message | string } | null>(null);
  useEffect(() => {
    if (!message || !needs) return;
    let live = true;
    withViews(message).then(
      (m) => live && setViewed({ of: message, shown: m }),
      (e) => live && setViewed({ of: message, shown: String(e) }),
    );
    return () => {
      live = false;
    };
  }, [message, needs]);
  const ready = !needs ? message : viewed?.of === message ? viewed.shown : null;

  // Thème suivi (lot IFT) : le corps reprend ses couleurs dès qu'il change.
  const look = useThemeName();
  const page = useMemo(() => {
    if (!message || ready === null) return "";
    if (typeof ready === "string") return preparedPage(wrapText(ready, dark, look), prepareLinks);
    const raw =
      bodyMode === "text"
        ? wrapText(ready.bodyText, dark, look)
        : wrapBody(bodyMode === "simple" ? ready.bodySimple : ready.bodyHtml, ready.imagesAllowed, dark, look);
    return preparedPage(raw, prepareLinks);
  }, [message, ready, bodyMode, dark, look]);

  /**
   * Impression (lot IM) : le corps dans le mode d'affichage choisi, en thème
   * clair, sous un en-tête ; imprimé depuis un cadre caché sans script. `n`
   * recrée le cadre pour imprimer de nouveau le même message.
   */
  const [printing, setPrinting] = useState<{ page: string; n: number } | null>(null);
  const printNow = () => {
    if (!message || ready === null) return;
    const body =
      typeof ready === "string"
        ? wrapText(ready)
        : bodyMode === "text"
          ? wrapText(ready.bodyText)
          : wrapBody(bodyMode === "simple" ? ready.bodySimple : ready.bodyHtml, ready.imagesAllowed);
    const page = preparedPage(body, (doc) => {
      prepareLinks(doc);
      addPrintHead(doc, message);
    });
    setPrinting((p) => ({ page, n: (p?.n ?? 0) + 1 }));
  };
  const printRef = useRef(printNow);
  printRef.current = printNow;
  // Ctrl+P, aussi quand le corps du message a le focus (touches reçues par son cadre).
  const [onPrintKey] = useState(() => (e: KeyboardEvent) => {
    if (shortcutFor(e) !== "print") return;
    e.preventDefault();
    printRef.current();
  });
  useEffect(() => {
    window.addEventListener("keydown", onPrintKey);
    return () => window.removeEventListener("keydown", onPrintKey);
  }, [onPrintKey]);
  useEffect(() => setPrinting(null), [message?.id]);

  // Liens du message au clavier (lot IF2d) : L et Maj+L vont au lien suivant
  // ou précédent, qui reçoit le focus dans le cadre ; Entrée l'ouvre alors
  // comme un clic. L'adresse réelle du lien en cours est affichée et annoncée.
  const frameRef = useRef<HTMLIFrameElement | null>(null);
  const [linkHint, setLinkHint] = useState<string | null>(null);
  useEffect(() => setLinkHint(null), [message?.id, bodyMode]);
  const [onLinkKey] = useState(() => (e: KeyboardEvent) => {
    const id = shortcutFor(e);
    if (id !== "link" && id !== "linkBack") return;
    const target = e.target as Element | null;
    if (target?.closest?.("input, textarea, select, [contenteditable], [role='dialog'], [role='menu']")) return;
    const doc = frameRef.current?.contentDocument;
    if (!doc) return;
    e.preventDefault();
    const links = messageLinks(doc);
    const next = links[nextLinkIndex(links.length, links.indexOf(doc.activeElement as HTMLElement), id === "linkBack")];
    if (!next) {
      // Indication passagère : retirée après 5 secondes, si rien ne l'a remplacée.
      const none = t("Aucun lien dans ce message");
      setLinkHint(none);
      window.setTimeout(() => setLinkHint((hint) => (hint === none ? null : hint)), 5000);
      return;
    }
    next.focus();
    next.scrollIntoView({ block: "nearest" });
  });
  useEffect(() => {
    window.addEventListener("keydown", onLinkKey);
    return () => window.removeEventListener("keydown", onLinkKey);
  }, [onLinkKey]);
  /** Cadre du message chargé : touches et focus suivis dans son document. */
  const onFrameLoad = (frame: HTMLIFrameElement) => {
    const doc = frame.contentDocument;
    const win = frame.contentWindow;
    if (!doc || !win) return;
    win.addEventListener("keydown", onPrintKey);
    win.addEventListener("keydown", onLinkKey);
    // F6 et Maj+F6 pressées dans le message : rendues à la fenêtre, qui passe à la zone voisine.
    // F1 et Ctrl+K de même (lot IF7) : l'aide et la palette de commandes s'ouvrent aussi depuis le message.
    win.addEventListener("keydown", (e) => {
      if (!isZoneKey(e) && !isWindowKey(e)) return;
      e.preventDefault();
      const { key, shiftKey, ctrlKey, metaKey } = e;
      frame.dispatchEvent(new KeyboardEvent("keydown", { key, shiftKey, ctrlKey, metaKey, bubbles: true, cancelable: true }));
    });
    const style = doc.createElement("style");
    style.textContent = LINK_FOCUS_STYLE;
    doc.head?.appendChild(style);
    doc.addEventListener("focusin", (e) => {
      const link = (e.target as Element | null)?.closest?.("a[href], area[href]");
      setLinkHint(link ? linkAddress(link) : null);
    });
    doc.addEventListener("focusout", () => setLinkHint(null));
  };

  const BODY_MODES: { value: BodyMode; label: string }[] = [
    { value: "original", label: t("Original") },
    { value: "simple", label: t("HTML simplifié") },
    { value: "text", label: t("Texte brut") },
  ];
  /** Pièces en cours de téléchargement (clé : index, ou -1 pour « tout »). */
  const [busy, setBusy] = useState<number[]>([]);
  /** Menu contextuel d'une pièce jointe (lot IF3) : les commandes de sa carte. */
  const [attachmentMenu, setAttachmentMenu] = useState<{ a: AttachmentInfo; x: number; y: number } | null>(null);
  const run = async (key: number, job: () => Promise<void>) => {
    setBusy((b) => [...b, key]);
    try {
      await job();
    } finally {
      setBusy((b) => b.filter((x) => x !== key));
    }
  };

  // Expéditeur de confiance authentifié (lot IM) : images affichées d'office,
  // une fois par message, seulement dans l'affichage d'origine.
  const autoImages = useRef<number | null>(null);
  useEffect(() => {
    if (!message || imagesTrust !== "auto" || bodyMode !== "original" || message.imagesAllowed) return;
    if (!hasRemoteImages(message.bodyHtml) || autoImages.current === message.id) return;
    autoImages.current = message.id;
    void onShowImages(message);
  }, [message, imagesTrust, bodyMode, onShowImages]);

  const empty = (content: ReactNode) => (
    <section className="pane reading" aria-label={t("Volet de lecture")}>
      {toolbar}
      <div className="reading-empty">{content}</div>
    </section>
  );

  if (selectionCount > 1) {
    return empty(
      <>
        <Icon name="read" />
        <p>{t("{n} éléments sélectionnés", { n: selectionCount })}</p>
        <p className="muted">{t("Glissez-les vers un dossier, de n'importe quel compte.")}</p>
      </>,
    );
  }
  if (loading) return empty(<LibrixSpinner size={28} aria-label={t("Chargement")} />);
  if (!message) {
    return empty(
      <>
        <Icon name="read" />
        <p>{t("Sélectionnez un élément à lire")}</p>
        <p className="muted">{t("Rien n'est sélectionné")}</p>
      </>,
    );
  }

  return (
    <section className="pane reading" aria-label={t("Volet de lecture")}>
      {/* Barre de commandes à boutons avec texte, au-dessus du message (lot IFD) :
          la même, au même endroit, qu'un message soit ouvert ou non. */}
      {isValidElement<{ onPrint?: () => void; canPrint?: boolean }>(toolbar)
        ? cloneElement(toolbar, { onPrint: printNow, canPrint: ready !== null })
        : toolbar}
      <div className="reading-content">
      <div className="reading-head">
        <h1 className="reading-subject">{message.subject || t("(sans objet)")}</h1>
      </div>
      {labels && <div className="reading-labels">{labels}</div>}
      {thread}

      <div className="reading-sender">
        <Avatar name={message.fromName} size={40} color="colorful" />
        <div className="reading-sender-info">
          <div>
            <PersonName p={{ name: message.fromName || message.fromEmail, email: message.fromEmail }} onMenu={openPersonMenu}>
              <strong>{message.fromName}</strong> <span className="muted">&lt;{message.fromEmail}&gt;</span>
            </PersonName>
          </div>
          <RecipientLines key={message.id} message={message} onMenu={openPersonMenu} />
        </div>
        <div className="reading-actions">
          <div className="muted reading-date">{longDate(message.date)}</div>
          <Menu
            checkedValues={{ bodyMode: [bodyMode] }}
            onCheckedValueChange={(_, d) => saveGeneral({ bodyMode: d.checkedItems[0] as BodyMode })}
          >
            <MenuTrigger disableButtonEnhancement>
              <Button size="small" appearance="subtle" icon={<Icon name="view" />} title={t("Affichage du message")}>
                {BODY_MODES.find((m) => m.value === bodyMode)?.label}
              </Button>
            </MenuTrigger>
            <MenuPopover>
              <MenuList>
                {BODY_MODES.map((m) => (
                  <MenuItemRadio key={m.value} name="bodyMode" value={m.value}>
                    {m.label}
                  </MenuItemRadio>
                ))}
              </MenuList>
            </MenuPopover>
          </Menu>
        </div>
      </div>

      {message.senderCheck && (
        <div className="signature-bar signature-warning" role="alert">
          <div className="signature-line">
            <Icon name="sender-warning" />
            <span className="signature-text">
              {t(
                "Expéditeur non vérifié : le serveur de réception n'a pas pu confirmer que ce message vient de {domain}. Méfiez-vous des liens, des pièces jointes et des demandes de paiement.",
                { domain: message.fromEmail.split("@").pop() || message.fromEmail },
              )}
              {` (${message.senderCheck === "dmarc" ? "DMARC" : "SPF"})`}
            </span>
          </div>
        </div>
      )}

      {message.encryption && (
        <div
          className={`signature-bar ${message.encryption === "ok" ? "encryption-ok" : "signature-warning"}`}
          role="status"
        >
          <div className="signature-line">
            <Icon name="encrypted" />
            <span className="signature-text">
              {message.encryption === "ok"
                ? t("Message chiffré, lu avec votre certificat. Son contenu n'est pas gardé en clair sur cet ordinateur.")
                : message.encryption}
            </span>
          </div>
        </div>
      )}

      {(() => {
        const signature = signatureOf(message);
        return signature && onCheckSignature ? (
          <SignatureBar key={message.id} signature={signature} onCheck={() => onCheckSignature(message, false)} />
        ) : null;
      })()}

      {receipt}

      {unsubscribe}
      {junk}

      {(() => {
        const ics = onAddInvitation ? invitationOf(message) : undefined;
        return ics && onAddInvitation ? <InvitationBar key={`${message.id}|${ics.index}`} message={message} ics={ics} onApply={onAddInvitation} onAnswer={onAnswerInvitation} /> : null;
      })()}

      {personMenu && (
        <ContextMenu x={personMenu.x} y={personMenu.y} items={personItems(personMenu.p)} onClose={() => setPersonMenu(null)} />
      )}
      {attachmentMenu && (
        <ContextMenu
          x={attachmentMenu.x}
          y={attachmentMenu.y}
          onClose={() => setAttachmentMenu(null)}
          items={((a: AttachmentInfo): ContextMenuItem[] => {
            const preview = canPreview(a.name) ? onPreviewAttachment : undefined;
            const off = busy.includes(a.index);
            return [
              ...(preview
                ? [{ label: t("Aperçu"), icon: <Icon name="view" size={16} />, disabled: off, onClick: () => void run(a.index, () => preview(message, a)) }]
                : []),
              {
                label: t("Ouvrir avec l'application par défaut"),
                icon: <Icon name="open-window" size={16} />,
                disabled: off,
                onClick: () => void run(a.index, () => onOpenAttachment(message, a)),
              },
              {
                label: t("Enregistrer sous…"),
                icon: <Icon name="download" size={16} />,
                disabled: off,
                onClick: () => void run(a.index, () => onSaveAttachments(message, [a])),
              },
            ];
          })(attachmentMenu.a)}
        />
      )}
      {message.attachments.length > 0 && (
        <div className="attachment-list">
          {message.attachments.map((a) => {
            const preview = canPreview(a.name) ? onPreviewAttachment : undefined;
            return (
            <div
              key={a.index}
              className="attachment-card"
              // Clic droit sur la carte (lot IF3) ; au clavier, depuis son bouton principal.
              onContextMenu={(e) => {
                e.preventDefault();
                setAttachmentMenu({ a, x: e.clientX, y: e.clientY });
              }}
            >
              <button
                type="button"
                className="attachment-open"
                onKeyDown={menuTriggers((x, y) => setAttachmentMenu({ a, x, y })).onKeyDown}
                title={preview ? t("Aperçu de {name}", { name: a.name }) : t("Ouvrir {name}", { name: a.name })}
                disabled={busy.includes(a.index)}
                onClick={() => run(a.index, () => (preview ? preview(message, a) : onOpenAttachment(message, a)))}
              >
                {busy.includes(a.index) ? <LibrixSpinner size={16} aria-label={t("Chargement")} /> : <FileTypeIcon name={a.name} contentType={a.contentType} />}
                <span className="attachment-text">
                  <span className="attachment-name">{a.name}</span>
                  <span className="attachment-size">{fileSize(a.size)}</span>
                </span>
              </button>
              {preview && (
                <Button
                  size="small"
                  appearance="subtle"
                  icon={<Icon name="open-window" size={16} />}
                  title={t("Ouvrir avec l'application par défaut")}
                  aria-label={t("Ouvrir {name} avec l'application par défaut", { name: a.name })}
                  disabled={busy.includes(a.index)}
                  onClick={() => run(a.index, () => onOpenAttachment(message, a))}
                />
              )}
              <Button
                size="small"
                appearance="subtle"
                icon={<Icon name="download" size={16} />}
                title={t("Enregistrer sous…")}
                aria-label={t("Enregistrer {name} sous…", { name: a.name })}
                disabled={busy.includes(a.index)}
                onClick={() => run(a.index, () => onSaveAttachments(message, [a]))}
              />
            </div>
            );
          })}
          {message.attachments.length > 1 && (
            <Button
              size="small"
              appearance="transparent"
              icon={busy.includes(-1) ? <LibrixSpinner size={16} /> : <Icon name="download" size={16} />}
              disabled={busy.includes(-1)}
              onClick={() => run(-1, () => onSaveAttachments(message, message.attachments))}
            >
              {t("Tout enregistrer sous… ({n})", { n: message.attachments.length })}
            </Button>
          )}
        </div>
      )}

      {bodyMode === "original" && !message.imagesAllowed && !message.encryption && hasRemoteImages(message.bodyHtml) && (
        <div className="images-banner" role="status">
          <Icon name="images-blocked" />
          <span>
            {imagesTrust === "unverified"
              ? t("Expéditeur de confiance, mais votre serveur ne l'a pas authentifié pour ce message : images distantes non affichées.")
              : t("Pour protéger votre vie privée, les images distantes de ce message ne sont pas affichées.")}
          </span>
          <Button
            size="small"
            appearance="secondary"
            icon={busy.includes(-2) ? <LibrixSpinner size={16} /> : undefined}
            disabled={busy.includes(-2) || busy.includes(-3)}
            onClick={() => run(-2, () => onShowImages(message))}
          >
            {busy.includes(-2) ? t("Téléchargement…") : t("Afficher les images")}
          </Button>
          {imagesTrust === "offer" && onTrustSender && (
            <Button
              size="small"
              appearance="subtle"
              title={t("Images de {email} toujours affichées, tant que votre serveur l'authentifie (Paramètres › Sécurité pour revenir en arrière).", {
                email: message.fromEmail,
              })}
              disabled={busy.includes(-2) || busy.includes(-3)}
              onClick={() => run(-3, () => onTrustSender(message))}
            >
              {t("Toujours pour cet expéditeur")}
            </Button>
          )}
        </div>
      )}

      {/*
        Aucun script, aucun formulaire, aucune fenêtre surgissante.
        allow-same-origin : seulement pour que cette fenêtre réécrive les
        liens (sans allow-scripts, le message n'en tire rien) ; les liens en
        target="_blank" deviennent des demandes de fenêtre, toutes refusées
        par le backend (lien ouvert dans le navigateur externe).
      */}
      <iframe
        key={`${message.id}-${message.imagesAllowed}-${dark}-${bodyMode}`}
        className="reading-body"
        title={t("Contenu du message")}
        ref={frameRef}
        sandbox="allow-same-origin allow-popups"
        onLoad={(e) => onFrameLoad(e.currentTarget)}
        srcDoc={/* nosemgrep: librix-raw-html-sink -- corps du mail dans l'iframe sans script : texte échappé, HTML simplifié par ammonia, ou Original sans meta, link ni base, comme Thunderbird ; liens réécrits par preparedPage */
          page
        }
      />
      {/* Adresse du lien atteint au clavier (lot IF2d) : affichée, et annoncée par les lecteurs d'écran. */}
      <div className="link-hint" role="status" aria-live="polite">
        {linkHint}
      </div>
      {/*
        Impression (lot IM) : cadre caché, toujours sans script ;
        allow-modals pour la seule fenêtre d'impression, ouverte par
        l'application au chargement.
      */}
      {printing && (
        <iframe
          key={printing.n}
          className="print-frame"
          title={t("Impression")}
          aria-hidden="true"
          tabIndex={-1}
          sandbox="allow-same-origin allow-modals"
          onLoad={(e) => e.currentTarget.contentWindow?.print()}
          srcDoc={/* nosemgrep: librix-raw-html-sink -- même page que le volet de lecture (texte échappé, HTML simplifié par ammonia, ou Original sans meta, link ni base ; liens réécrits), en thème clair, plus un en-tête écrit par textContent ; cadre sans allow-scripts */
            printing.page
          }
        />
      )}
      {suspect && (
        <Dialog open onOpenChange={(_, d) => !d.open && setSuspect(null)}>
          <DialogSurface className="small-dialog">
            <DialogBody>
              <DialogTitle action={null}>
                <span className="suspect-title">
                  <Icon name="warning" size={24} />
                  {t("Lien trompeur")}
                </span>
              </DialogTitle>
              <DialogContent>
                <p className="dialog-text">
                  {t("Ce lien affiche « {shown} » mais mène à « {real} ». C'est souvent signe d'hameçonnage.", {
                    shown: suspect.shown,
                    real: suspect.real,
                  })}
                </p>
                <p className="dialog-text link-target">{suspect.url}</p>
              </DialogContent>
              <DialogActions>
                <ActionButtons>
                  <Button
                    onClick={() => {
                      void api.openUrl(suspect.url).catch(() => {});
                      setSuspect(null);
                    }}
                  >
                    {t("Ouvrir quand même")}
                  </Button>
                  <Button appearance="primary" onClick={() => setSuspect(null)}>
                    {t("Annuler")}
                  </Button>
                </ActionButtons>
              </DialogActions>
            </DialogBody>
          </DialogSurface>
        </Dialog>
      )}
      </div>
    </section>
  );
}
