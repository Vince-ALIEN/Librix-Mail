// Contacts : carnets et groupes à gauche, tous les contacts au milieu en
// grille regroupée par initiale, fiche à droite quand un contact est ouvert (lot RC1).
import { groupAddresses, membersOf } from "../contact-groups";
import { moveFocus } from "../roving";
import { ContextMenu, isMenuKey, type ContextMenuItem } from "./ContextMenu";
import { Avatar, Button, Field, Input, SearchBox, Select, Textarea } from "@fluentui/react-components";
import { LibrixSpinner } from "./LibrixSpinner";
import { Icon } from "../icons";
import { useEffect, useMemo, useState } from "react";
import { api } from "../api";
import { locale, t } from "../i18n";
import type { Account, Contact, PimCollection } from "../types";
import { contactName, useGeneral } from "../general";
import { ConfirmDialog } from "./Dialogs";
import { PimTransfer } from "./PimTransfer";
import { incomplete } from "../required";
import { ContactGroupForm } from "./ContactGroupForm";

/** Fiche sans nom ni adresse : rien à enregistrer. */
function contactEmpty(c: Contact): boolean {
  return ![c.givenName, c.familyName, c.name, ...c.emails].some((v) => (v ?? "").trim() !== "");
}

interface Props {
  accounts: Account[];
  /** Écrire à ce contact (nouveau message) ; pour un groupe, ses adresses séparées par des points-virgules. */
  onWrite: (email: string, name: string) => void;
  notify: (title: string, body?: string, intent?: "success" | "error" | "info") => void;
  /** Incrémenté après une synchronisation : la liste est relue. */
  version: number;
  /**
   * Personne à ajouter, venue d'un message (« Ajouter aux contacts ») : sa
   * fiche s'ouvre pré-remplie, ou la fiche existante si l'adresse est connue.
   */
  prefill?: ContactPrefill | null;
  /** La personne demandée a été prise en compte. */
  onPrefilled?: () => void;
}

/** Personne à ajouter aux contacts ; `nonce` distingue deux demandes identiques. */
export interface ContactPrefill {
  name: string;
  email: string;
  nonce: number;
}

const SOURCE_KEY = "librix.contacts.source";

const empty = (): Contact => ({
  id: "",
  source: "local",
  uid: "",
  name: "",
  givenName: "",
  familyName: "",
  emails: [""],
  phones: [""],
  organization: "",
  title: "",
  url: "",
  note: "",
});

/** Groupe neuf (lot GR) : un nom et des membres. */
const emptyGroup = (): Contact => ({ ...empty(), emails: [], phones: [], group: true, members: [] });

/** Prénom et nom de la fiche ; à défaut, déduits du nom affiché (dernier mot = nom). */
function nameParts(c: Contact): { givenName: string; familyName: string } {
  if (c.givenName?.trim() || c.familyName?.trim()) return { givenName: c.givenName ?? "", familyName: c.familyName ?? "" };
  const name = c.name.trim();
  const cut = name.lastIndexOf(" ");
  return cut < 0 ? { givenName: "", familyName: name } : { givenName: name.slice(0, cut), familyName: name.slice(cut + 1) };
}

export function ContactsView({ accounts, onWrite, notify, version, prefill, onPrefilled }: Props) {
  const { nameOrder } = useGeneral();
  const display = (c: Contact) => contactName(c, nameOrder);
  /** Nom de la fiche en cours de saisie, dans l'ordre choisi. */
  const liveLabel = (c: Contact) => {
    const given = (c.givenName ?? "").trim();
    const family = (c.familyName ?? "").trim();
    if (given && family) return contactName({ name: c.name, givenName: given, familyName: family }, nameOrder);
    return given || family || c.name;
  };
  const [list, setList] = useState<Contact[] | null>(null);
  const [books, setBooks] = useState<PimCollection[]>([]);
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<string | null>(null);
  const [draft, setDraft] = useState<Contact | null>(null);
  const [book, setBook] = useState("local:contacts");
  const [busy, setBusy] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [menu, setMenu] = useState<{ c: Contact; x: number; y: number } | null>(null);
  /** Lettre de la section en haut de la grille : marquée dans la barre des lettres (lot RC1). */
  const [atLetter, setAtLetter] = useState<string | null>(null);
  /** Groupe choisi dans le volet de gauche : la grille ne montre que ses membres (lot RC1). */
  const [groupFilter, setGroupFilter] = useState<string | null>(null);
  /**
   * Prénom et nom montrés à l'ouverture de la fiche : tant qu'ils ne changent
   * pas, le nom affiché d'origine est gardé (« Dupont, Jean (ACME) »,
   * « Mairie de Lyon »), et une fiche sans prénom ni nom séparés n'en reçoit
   * pas de déduits (relecture du 12 novembre, n° 43).
   */
  const [opened, setOpened] = useState({ givenName: "", familyName: "", derived: false });
  /** Compte affiché (« all » : tous), retenu d'une ouverture à l'autre. */
  const [source, setSourceState] = useState<string>(() => {
    try {
      return localStorage.getItem(SOURCE_KEY) ?? "all";
    } catch {
      return "all";
    }
  });
  const setSource = (value: string) => {
    setSourceState(value);
    try {
      localStorage.setItem(SOURCE_KEY, value);
    } catch {
      /* stockage indisponible : choix gardé pour cette session */
    }
  };

  const reload = async () => {
    const [contacts, collections] = await Promise.all([api.contacts(), api.pimCollections()]);
    setList(contacts);
    setBooks(collections.filter((c) => c.kind === "contacts"));
  };

  useEffect(() => {
    reload().catch((e) => notify(t("Contacts illisibles"), String(e), "error"));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [version]);

  const accountName = (id: string) => (id === "local" ? t("Sur cet ordinateur") : (accounts.find((a) => a.id === id)?.name ?? id));
  const bookLabel = (c: PimCollection) => (c.account === "local" ? c.name : `${c.name} — ${accountName(c.account)}`);

  /** Comptes ayant un carnet ou des contacts, dans l'ordre des comptes, « Sur cet ordinateur » en dernier. */
  const sources = useMemo(() => {
    const ids = new Set([...books.map((b) => b.account), ...(list ?? []).map((c) => c.source)]);
    const ordered = accounts.filter((a) => ids.has(a.id)).map((a) => a.id);
    if (ids.has("local")) ordered.push("local");
    return ordered.map((id) => ({
      id,
      name: accountName(id),
      color: id === "local" ? "#6b7280" : (accounts.find((a) => a.id === id)?.color ?? "#6b7280"),
      count: (list ?? []).filter((c) => c.source === id).length,
    }));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [books, list, accounts]);
  const current = source === "all" || sources.some((x) => x.id === source) ? source : "all";
  const colorOf = (id: string) => sources.find((x) => x.id === id)?.color;

  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    const all = (list ?? []).filter((c) => current === "all" || c.source === current);
    return q
      ? all.filter((c) =>
          [c.name, c.givenName ?? "", c.familyName ?? "", c.organization, c.title ?? "", ...c.emails, ...c.phones].some((s) =>
            s.toLowerCase().includes(q),
          ),
        )
      : all;
  }, [list, query, current]);

  const grouped = useMemo(() => {
    const map = new Map<string, Contact[]>();
    // Tri et initiales selon l'ordre choisi (Paramètres › Général).
    const sorted = shown
      .map((c) => ({ c, label: display(c) || c.emails[0] || "#" }))
      .sort((a, b) => a.label.localeCompare(b.label, locale(), { sensitivity: "base" }));
    for (const { c, label } of sorted) {
      const letter = label.trim().charAt(0).toUpperCase();
      const key = /\p{L}/u.test(letter) ? letter.normalize("NFD").charAt(0) : "#";
      map.set(key, [...(map.get(key) ?? []), c]);
    }
    return [...map.entries()].sort(([a], [b]) => a.localeCompare(b, locale()));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [shown, nameOrder]);

  /** Fiche affichée dans le formulaire, prénom et nom déduits si besoin. */
  const show = (c: Contact) => {
    const parts = nameParts(c);
    setOpened({ ...parts, derived: !c.givenName?.trim() && !c.familyName?.trim() });
    setDraft({ ...c, ...parts, emails: c.emails.length ? c.emails : [""], phones: c.phones.length ? c.phones : [""] });
  };

  const open = (c: Contact) => {
    setSelected(c.id);
    show(c);
    // Carnet d'origine : celui dont l'adresse préfixe celle de la fiche.
    const where = books.find((b) => b.account === c.source && c.id.startsWith(`${b.account}|${b.url}`));
    setBook(c.source === "local" ? "local:contacts" : (where ?? books.find((b) => b.account === c.source))?.url ?? "local:contacts");
  };

  const create = (group = false) => {
    setSelected(null);
    setOpened({ givenName: "", familyName: "", derived: false });
    setDraft(group ? emptyGroup() : empty());
    // Carnet du compte affiché, sinon le premier carnet synchronisé.
    const preferred = current !== "all" ? books.find((b) => b.account === current) : undefined;
    setBook((preferred ?? books.find((b) => b.account !== "local"))?.url ?? "local:contacts");
  };

  // « Ajouter aux contacts » depuis un message : une fois les contacts lus,
  // fiche existante si l'adresse est connue, sinon nouvelle fiche pré-remplie.
  useEffect(() => {
    if (!prefill || list === null) return;
    const email = prefill.email.trim();
    const known = list.find((c) => !c.group && c.emails.some((e) => e.trim().toLowerCase() === email.toLowerCase()));
    if (known) {
      open(known);
      notify(t("Déjà dans vos contacts"), t("{email} est déjà dans la fiche de {name}.", { email, name: display(known) || email }), "info");
    } else {
      create();
      const name = prefill.name.trim() && prefill.name.trim() !== email ? prefill.name.trim() : "";
      const parts = name ? nameParts({ ...empty(), name }) : { givenName: "", familyName: "" };
      setDraft({ ...empty(), name, ...parts, emails: [email] });
    }
    onPrefilled?.();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [prefill?.nonce, list === null]);

  /** Groupe (lot GR) : un nom et des membres ; gardé ici si le carnet n'a pas de groupes. */
  const saveGroup = async (group: Contact) => {
    const name = group.name.trim();
    if (!name) return notify(t("Groupe sans nom"), t("Donnez un nom au groupe."), "info");
    setBusy(true);
    try {
      const saved = await api.saveContact({ ...group, name, emails: [], phones: [], givenName: "", familyName: "" }, book);
      await reload();
      setSelected(saved.id);
      show(saved);
      const wanted = books.find((b) => b.url === book)?.account;
      if (saved.source === "local" && wanted && wanted !== "local") {
        setBook("local:contacts");
        notify(t("Groupe gardé sur cet ordinateur"), t("Ce carnet ne garde pas de groupes : « {name} » reste sur cet ordinateur, ses membres restent dans leur carnet.", { name }), "info");
      } else {
        notify(t("Groupe enregistré"), name);
      }
    } catch (e) {
      notify(t("Groupe non enregistré"), String(e), "error");
    } finally {
      setBusy(false);
    }
  };

  const save = async () => {
    if (!draft) return;
    if (draft.group) return saveGroup(draft);
    const givenName = (draft.givenName ?? "").trim();
    const familyName = (draft.familyName ?? "").trim();
    const unchanged = sameNames;
    const contact = {
      ...draft,
      givenName: unchanged && opened.derived ? "" : givenName,
      familyName: unchanged && opened.derived ? "" : familyName,
      // Nom affiché d'origine gardé si prénom et nom n'ont pas changé ; sinon
      // « Prénom Nom » (usage vCard). L'ordre à l'écran suit le réglage.
      name: unchanged && draft.name.trim() ? draft.name : [givenName, familyName].filter(Boolean).join(" "),
      emails: draft.emails.map((e) => e.trim()).filter(Boolean),
      phones: draft.phones.map((p) => p.trim()).filter(Boolean),
    };
    if (!contact.name && contact.emails.length === 0) return notify(t("Contact vide"), t("Indiquez au moins un nom ou une adresse."), "info");
    if (!contact.name) contact.name = contact.emails[0];
    setBusy(true);
    try {
      const saved = await api.saveContact(contact, book);
      await reload();
      setSelected(saved.id);
      show(saved);
      notify(t("Contact enregistré"), saved.name);
    } catch (e) {
      notify(t("Contact non enregistré"), String(e), "error");
    } finally {
      setBusy(false);
    }
  };

  const remove = async () => {
    if (!draft?.id) return setDraft(null);
    setBusy(true);
    try {
      await api.pimDelete(draft.id);
      await reload();
      setDraft(null);
      setSelected(null);
      notify(draft.group ? t("Groupe supprimé") : t("Contact supprimé"), draft.name);
    } catch (e) {
      notify(t("Suppression impossible"), String(e), "error");
    } finally {
      setBusy(false);
    }
  };

  const setList_ = (field: "emails" | "phones", index: number, value: string) =>
    setDraft((d) => (d ? { ...d, [field]: d[field].map((x, i) => (i === index ? value : x)) } : d));

  const sameNames =
    !!draft?.id && (draft.givenName ?? "").trim() === opened.givenName.trim() && (draft.familyName ?? "").trim() === opened.familyName.trim();
  // Prénom et nom inchangés : le nom tel qu'enregistré (celui de la liste).
  const draftLabel = !draft
    ? ""
    : sameNames && opened.derived
      ? draft.name
      : sameNames
        ? display(draft)
        : liveLabel(draft);
  // Menu contextuel d'une ligne (lot IF3) : les commandes de la fiche, sans commande nouvelle.
  const menuItems = (c: Contact): ContextMenuItem[] => {
    const addresses = c.group ? groupAddresses(c, list ?? []).emails : c.emails.filter(Boolean);
    return [
      { label: c.group ? t("Ouvrir le groupe") : t("Ouvrir la fiche"), icon: <Icon name={c.group ? "group" : "person"} size={16} />, onClick: () => open(c) },
      {
        label: c.group ? t("Écrire au groupe") : t("Écrire un message"),
        icon: <Icon name="mail" size={16} />,
        disabled: addresses.length === 0,
        onClick: () => (c.group ? onWrite(addresses.join("; "), "") : onWrite(addresses[0], display(c))),
      },
      {
        label: t("Supprimer"),
        icon: <Icon name="delete" size={16} />,
        danger: true,
        // La fiche s'ouvre et la confirmation habituelle est demandée.
        onClick: () => {
          open(c);
          setConfirmDelete(true);
        },
      },
    ];
  };

  // Groupes (lot GR) dans le volet de gauche ; un groupe choisi limite la grille à ses membres (lot RC1).
  const groupList = useMemo(
    () => (list ?? []).filter((c) => c.group).sort((a, b) => a.name.localeCompare(b.name, locale(), { sensitivity: "base" })),
    [list],
  );
  const pickedGroup = groupFilter ? groupList.find((g) => g.id === groupFilter) : undefined;
  const memberIds = useMemo(
    () => (pickedGroup ? new Set(membersOf(pickedGroup, list ?? []).flatMap((m) => (m.contact ? [m.contact.id] : []))) : null),
    [pickedGroup, list],
  );
  const cards = useMemo(
    () => grouped.map(([letter, items]) => [letter, items.filter((c) => !c.group && (!memberIds || memberIds.has(c.id)))] as const).filter(([, items]) => items.length > 0),
    [grouped, memberIds],
  );
  const cardCount = cards.reduce((n, [, items]) => n + items.length, 0);
  const people = (list ?? []).filter((c) => !c.group);
  const heading = pickedGroup ? pickedGroup.name : current === "all" ? t("Tous les contacts") : accountName(current);
  const present = new Set(cards.map(([letter]) => letter));
  const close = () => {
    setDraft(null);
    setSelected(null);
  };

  // Arrêt de tabulation de la liste : la fiche ouverte si elle est affichée, sinon la première carte.
  const flat = cards.flatMap(([, items]) => items);
  const tabStop = flat.some((c) => c.id === selected) ? selected : flat[0]?.id;
  return (
    <div className={draft ? "pim-view contacts-view has-detail" : "pim-view contacts-view"}>
      <section className="pane contacts-list">
        <div className="pim-toolbar">
          <Button appearance="primary" icon={<Icon name="contact-add" />} onClick={() => create()}>
            {t("Nouveau contact")}
          </Button>
          <Button icon={<Icon name="group-add" />} onClick={() => create(true)}>
            {t("Nouveau groupe")}
          </Button>
          <PimTransfer
            kind="contacts"
            collections={books}
            accounts={accounts}
            notify={notify}
            onImported={() => void reload().catch((e) => notify(t("Contacts illisibles"), String(e), "error"))}
          />
        </div>
        <SearchBox className="pim-search" placeholder={t("Rechercher un contact")} value={query} onChange={(_, d) => setQuery(d.value)} />
        <div className="contacts-side">
          <div className="contacts-side-title">{t("Carnets d'adresses")}</div>
          <button
            type="button"
            aria-pressed={current === "all" && !pickedGroup}
            className={current === "all" && !pickedGroup ? "contact-source on" : "contact-source"}
            onClick={() => {
              setSource("all");
              setGroupFilter(null);
            }}
          >
            <span className="contact-source-name">{t("Tous")}</span>
            <span className="contact-count">{people.length}</span>
          </button>
          {sources.map((x) => (
            <button
              key={x.id}
              type="button"
              aria-pressed={current === x.id && !pickedGroup}
              className={current === x.id && !pickedGroup ? "contact-source on" : "contact-source"}
              onClick={() => {
                setSource(x.id);
                setGroupFilter(null);
              }}
              title={x.name}
            >
              <span className="account-dot" style={{ background: x.color }} />
              <span className="contact-source-name">{x.name}</span>
              <span className="contact-count">{x.count}</span>
            </button>
          ))}
          <div className="contacts-side-title">{t("Groupes et listes de diffusion")}</div>
          {groupList.length === 0 && <p className="muted contacts-side-empty">{t("Aucun groupe.")}</p>}
          {groupList.map((g) => (
            <button
              key={g.id}
              type="button"
              aria-pressed={g.id === groupFilter}
              className={g.id === groupFilter ? "contact-source contact-group on" : "contact-source contact-group"}
              onClick={() => {
                setGroupFilter(g.id);
                open(g);
              }}
              onContextMenu={(e) => {
                e.preventDefault();
                setMenu({ c: g, x: e.clientX, y: e.clientY });
              }}
            >
              <Icon name="group" size={16} />
              <span className="contact-text">
                <span className="contact-source-name">{g.name}</span>
                <span className="muted">
                  {(g.members?.length ?? 0) > 1
                    ? t("Groupe, {n} membres", { n: g.members?.length ?? 0 })
                    : t("Groupe, {n} membre", { n: g.members?.length ?? 0 })}
                </span>
              </span>
            </button>
          ))}
        </div>
      </section>

      {draft && (
      <section className="pane contact-detail">
        <Button
          className="contact-close"
          appearance="subtle"
          icon={<Icon name="close" />}
          aria-label={t("Fermer la fiche")}
          title={t("Fermer la fiche")}
          onClick={close}
        />
        <div className="contact-detail-body">
        {draft.group ? (
          <ContactGroupForm
            draft={draft}
            onChange={setDraft}
            all={list ?? []}
            books={books}
            book={book}
            onBook={setBook}
            bookLabel={bookLabel}
            display={display}
            busy={busy}
            onSave={() => void save()}
            onDelete={() => (draft.id ? setConfirmDelete(true) : void remove())}
            onWrite={(addresses) => onWrite(addresses, "")}
          />
        ) : (
          <div className="contact-form">
            <div className="contact-head">
              <Avatar name={draftLabel || "?"} size={56} color="colorful" />
              <h2>{draftLabel || t("Nouveau contact")}</h2>
              <span className="contact-actions">
                {draft.emails[0] && (
                  <Button icon={<Icon name="mail" />} onClick={() => onWrite(draft.emails[0], draft.name)}>
                    {t("Écrire")}
                  </Button>
                )}
                <Button
                  appearance="primary"
                  icon={busy ? <LibrixSpinner size={20} /> : <Icon name="save" />}
                  {...incomplete(contactEmpty(draft) ? t("Indiquez au moins un nom ou une adresse.") : undefined, busy)}
                  onClick={save}
                >
                  {t("Enregistrer")}
                </Button>
                <Button icon={<Icon name="delete" />} disabled={busy} onClick={() => (draft.id ? setConfirmDelete(true) : remove())}>
                  {draft.id ? t("Supprimer") : t("Annuler")}
                </Button>
              </span>
            </div>
            <Field label={t("Carnet d'adresses")}>
              <Select value={book} onChange={(_, d) => setBook(d.value)}>
                {books.map((b) => (
                  <option key={b.url} value={b.url}>
                    {bookLabel(b)}
                  </option>
                ))}
              </Select>
            </Field>
            <div className={nameOrder === "last-first" ? "contact-names reversed" : "contact-names"}>
              <Field label={t("Prénom")}>
                <Input
                  value={draft.givenName ?? ""}
                  onChange={(_, d) => setDraft({ ...draft, givenName: d.value })}
                  autoFocus={!draft.id && nameOrder === "first-last"}
                />
              </Field>
              <Field label={t("Nom")}>
                <Input
                  value={draft.familyName ?? ""}
                  onChange={(_, d) => setDraft({ ...draft, familyName: d.value })}
                  autoFocus={!draft.id && nameOrder === "last-first"}
                />
              </Field>
            </div>
            <Field label={t("Société")}>
              <Input value={draft.organization} onChange={(_, d) => setDraft({ ...draft, organization: d.value })} />
            </Field>
            <Field label={t("Fonction")}>
              <Input value={draft.title ?? ""} onChange={(_, d) => setDraft({ ...draft, title: d.value })} />
            </Field>
            <Field label={t("Site internet")}>
              <Input type="url" placeholder="https://" value={draft.url ?? ""} onChange={(_, d) => setDraft({ ...draft, url: d.value })} />
            </Field>
            {(["emails", "phones"] as const).map((field) => (
              <Field key={field} label={field === "emails" ? t("Adresses e-mail") : t("Téléphones")}>
                <div className="contact-multi">
                  {draft[field].map((v, i) => (
                    <Input key={i} value={v} type={field === "emails" ? "email" : "tel"} onChange={(_, d) => setList_(field, i, d.value)} />
                  ))}
                  <Button size="small" appearance="transparent" icon={<Icon name="add" />} onClick={() => setDraft({ ...draft, [field]: [...draft[field], ""] })}>
                    {field === "emails" ? t("Ajouter une adresse") : t("Ajouter un numéro")}
                  </Button>
                </div>
              </Field>
            ))}
            <Field label={t("Notes")}>
              <Textarea value={draft.note} rows={4} resize="vertical" onChange={(_, d) => setDraft({ ...draft, note: d.value })} />
            </Field>
          </div>
        )}
        </div>
      </section>
      )}

      <section className="pane contacts-cards" aria-label={heading}>
        <div className="contacts-cards-head">
          <h2>{heading}</h2>
          <span className="muted">{cardCount > 1 ? t("{n} contacts", { n: cardCount }) : t("{n} contact", { n: cardCount })}</span>
        </div>
        <div className="contacts-cards-body">
          <nav className="contacts-letters" aria-label={t("Aller à la lettre")}>
            {["#", ..."ABCDEFGHIJKLMNOPQRSTUVWXYZ"].map((letter) => (
              <button
                key={letter}
                type="button"
                tabIndex={-1}
                disabled={!present.has(letter)}
                aria-current={(atLetter ?? cards[0]?.[0]) === letter ? "true" : undefined}
                onClick={() => {
                  setAtLetter(letter);
                  document.getElementById(`contacts-letter-${letter}`)?.scrollIntoView({ block: "start" });
                }}
              >
                {letter}
              </button>
            ))}
          </nav>
          <div
            className="contacts-scroll"
            onScroll={(e) => {
              // Section dont le titre a passé le haut de la grille : la lettre courante.
              const top = e.currentTarget.getBoundingClientRect().top + 4;
              let at: string | null = null;
              for (const section of e.currentTarget.querySelectorAll<HTMLElement>("[data-letter]")) {
                if (section.getBoundingClientRect().top <= top) at = section.dataset.letter ?? null;
                else break;
              }
              if (at !== atLetter) setAtLetter(at);
            }}
          >
            {list === null && <LibrixSpinner size={28} className="list-loading" aria-label={t("Chargement")} />}
            {list !== null && cardCount === 0 && <div className="list-empty">{query ? t("Aucun résultat.") : t("Aucun contact.")}</div>}
            {cards.map(([letter, items]) => (
              <div key={letter} id={`contacts-letter-${letter}`} data-letter={letter}>
                <div className="group-label">{letter}</div>
                <div className="contacts-grid">
                  {items.map((c) => (
                    <button
                      key={c.id}
                      type="button"
                      className={c.id === selected ? "contact-row selected" : "contact-row"}
                      // Clavier (lot IF2) : la liste est un seul arrêt de tabulation ; ↑ ↓ Début Fin
                      // passent d'une carte à l'autre, Entrée ouvre la fiche.
                      tabIndex={c.id === tabStop ? 0 : -1}
                      onKeyDown={(e) => {
                        if (e.ctrlKey || e.altKey || e.metaKey) return;
                        // Touche Menu ou Maj+F10 : menu contextuel de la carte (lot IF3).
                        if (isMenuKey(e)) {
                          e.preventDefault();
                          const box = e.currentTarget.getBoundingClientRect();
                          setMenu({ c, x: box.left + 24, y: box.bottom });
                          return;
                        }
                        const list = e.currentTarget.closest<HTMLElement>(".contacts-scroll");
                        const key = e.key === "ArrowRight" ? "ArrowDown" : e.key === "ArrowLeft" ? "ArrowUp" : e.key;
                        if (list && moveFocus(list, ".contact-row", key)) e.preventDefault();
                      }}
                      onContextMenu={(e) => {
                        e.preventDefault();
                        setMenu({ c, x: e.clientX, y: e.clientY });
                      }}
                      onClick={() => open(c)}
                    >
                      <Avatar name={display(c)} size={36} color="colorful" />
                      <span className="contact-text">
                        <span className="contact-name">{display(c)}</span>
                        <span className="muted contact-sub">
                          {current === "all" && sources.length > 1 && (
                            <span className="account-dot" style={{ background: colorOf(c.source) }} title={accountName(c.source)} />
                          )}
                          <span>{c.emails[0] || c.phones[0] || c.organization || accountName(c.source)}</span>
                        </span>
                      </span>
                    </button>
                  ))}
                </div>
              </div>
            ))}
          </div>
        </div>
      </section>
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menuItems(menu.c)} onClose={() => setMenu(null)} />}
      {confirmDelete && draft && (
        <ConfirmDialog
          title={draft.group ? t("Supprimer le groupe") : t("Supprimer le contact")}
          message={
            draft.group
              ? t("Le groupe « {name} » sera supprimé. Ses membres restent dans le carnet.", { name: draft.name || t("(sans titre)") })
              : t("La fiche de « {name} » sera supprimée.", { name: draftLabel || draft.emails[0] || t("(sans titre)") })
          }
          confirm={t("Supprimer")}
          onConfirm={remove}
          onClose={() => setConfirmDelete(false)}
        />
      )}
    </div>
  );
}
