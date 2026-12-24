// Parcours principaux de l'interface (lot E4), sur les comptes fictifs de
// src/mock.ts. Chaque test part d'une page neuve : stockage local vide.
import { expect, test, type BrowserContext, type Page } from "@playwright/test";

/** Ouvre une rédaction par « Nouveau courrier » et rend sa fenêtre. */
async function newMail(context: BrowserContext, page: Page): Promise<Page> {
  const [compose] = await Promise.all([
    context.waitForEvent("page"),
    page.getByRole("button", { name: "Nouveau courrier" }).click(),
  ]);
  // La fenêtre de rédaction charge une page entière : sur un agent d'intégration
  // chargé, cela dépasse les 5 s accordées par défaut à une attente.
  await expect(compose.getByLabel("Objet")).toBeVisible({ timeout: 20_000 });
  return compose;
}

/**
 * Clique sur « Envoyer ». La fenêtre se ferme dès l'envoi lancé (lot E1) :
 * un clic Playwright, qui attend encore la page après l'action, échouait
 * parfois sur « page fermée ». L'événement est donc envoyé sans attente.
 */
async function send(compose: Page) {
  await compose.getByRole("button", { name: "Envoyer", exact: true }).dispatchEvent("click");
}

/** Remplit destinataire, objet et texte. */
async function write(compose: Page, to: string, subject: string, body: string) {
  await compose.getByPlaceholder("Nom ou adresse").fill(to);
  await compose.getByLabel("Objet").fill(subject);
  await compose.getByLabel("Corps du message").click();
  await compose.keyboard.type(body);
}

test.beforeEach(async ({ page }) => {
  // Envoi immédiat dans les tests (lot W1 : 10 s par défaut), sauf ceux du délai,
  // qui le règlent eux-mêmes ; réglages déjà enregistrés laissés tels quels.
  await page.context().addInitScript(() => {
    if (localStorage.getItem("librix.mail") === null) localStorage.setItem("librix.mail", JSON.stringify({ undoSendSeconds: 0 }));
  });
  await page.goto("/");
});

test("démarrage : boîte de réception unifiée, dossiers et barre d'état", async ({ page }) => {
  await expect(page.getByText("Pièces manquantes pour la clôture")).toBeVisible();
  await expect(page.getByText("Votre relevé d'octobre est disponible")).toBeVisible();
  // Lot E3 : dossiers spéciaux dans la langue de l'interface.
  await expect(page.getByText("Éléments envoyés").first()).toBeVisible();
  // Lot E2 : pas d'indicateur d'attente, l'heure de la dernière synchronisation.
  await expect(page.getByText(/À jour à \d/)).toBeVisible();
  await expect(page.getByText("Synchronisation…")).toHaveCount(0);
});

test("lecture : le corps s'affiche dans un cadre sans script", async ({ page }) => {
  await page.getByText("Repas de dimanche").click();
  const frame = page.locator("iframe").first();
  // Défense du modèle de menace : le cadre du message n'exécute jamais de script.
  await expect(frame).toHaveAttribute("sandbox", /^(?!.*allow-scripts).*$/);
  await expect(page.frameLocator("iframe").first().locator("body")).toContainText("On se retrouve à 12 h 30 dimanche ?");
});

test("IM : Imprimer et Ctrl+P préparent un cadre caché, sans script, avec l'en-tête", async ({ page }) => {
  await page.getByText("Repas de dimanche").click();
  await expect(page.frameLocator("iframe.reading-body").locator("body")).toContainText("On se retrouve");
  // Bouton de la barre, ou du menu « Plus d'actions » si la barre est trop étroite (lot ET : « Étiqueter » en plus).
  const button = page.getByRole("button", { name: "Imprimer" });
  if (await button.isVisible()) await button.click();
  else {
    await page.getByTitle("Plus d'actions").click();
    await page.getByRole("menuitem", { name: "Imprimer" }).click();
  }
  const frame = page.locator("iframe.print-frame");
  await expect(frame).toHaveAttribute("sandbox", "allow-same-origin allow-modals");
  const printed = page.frameLocator("iframe.print-frame");
  await expect(printed.locator(".librix-print-head h1")).toHaveText("Repas de dimanche");
  await expect(printed.locator(".librix-print-head")).toContainText("Marie Dupont <marie.dupont@example.com>");
  await expect(printed.locator("body")).toContainText("On se retrouve à 12 h 30 dimanche ?");
  // Ctrl+P recrée le cadre (nouvelle impression du même message).
  await page.keyboard.press("Control+p");
  await expect(page.locator("iframe.print-frame")).toHaveCount(1);
});

test("lecture : un lien trompeur est réécrit avant l'affichage (audit S2)", async ({ page }) => {
  await page.getByText("Votre relevé d'octobre est disponible").click();
  const link = page.frameLocator("iframe").first().getByText("www.banque.example.com");
  await expect(link).toHaveAttribute("href", /^https:\/\/[^/]+\/suspect\?/);
  await expect(link).toHaveAttribute("title", "https://banque-exemple.example.net/connexion");
});

test("envoi : la fenêtre se ferme aussitôt, le résultat arrive dans la fenêtre principale", async ({ context, page }) => {
  const compose = await newMail(context, page);
  await write(compose, "marie.dupont@example.com", "Dimanche", "C'est noté !");
  const closed = compose.waitForEvent("close");
  await send(compose);
  await closed;
  await expect(page.getByText("Message envoyé", { exact: true })).toBeVisible();
  // Rien ne reste à reprendre : la copie de secours est retirée.
  await expect(page.getByText("Brouillon non enregistré retrouvé")).toHaveCount(0);
});

test("P7 : texte brut et citation calculés à la demande", async ({ context, page }) => {
  await page.getByText("Repas de dimanche").click();
  await page.getByTitle("Affichage du message").click();
  await page.getByRole("menuitemradio", { name: "Texte brut" }).click();
  await expect(page.frameLocator("iframe").first().locator("body")).toContainText("On se retrouve à 12 h 30 dimanche ?");
  const [reply] = await Promise.all([
    context.waitForEvent("page"),
    page.getByRole("button", { name: "Répondre", exact: true }).first().click(),
  ]);
  await expect(reply.getByLabel("Corps du message")).toContainText("On se retrouve à 12 h 30 dimanche ?");
});

test("J13 : destinataire d'un message envoyé proposé, puis écarté", async ({ context, page }) => {
  const compose = await newMail(context, page);
  const to = compose.getByPlaceholder("Nom ou adresse");
  await to.fill("jules");
  const option = compose.getByRole("option", { name: /jules\.bernard@partenaire\.example\.org/ });
  await expect(option).toBeVisible();
  await compose.getByRole("button", { name: "Ne plus proposer jules.bernard@partenaire.example.org" }).click();
  await expect(option).toHaveCount(0);
  await to.fill("");
  await to.fill("jules");
  // Délai de la complétion (120 ms) passé : toujours rien (les options du choix du compte ne comptent pas).
  await compose.waitForTimeout(400);
  await expect(compose.locator(".address-suggestions [role=option]")).toHaveCount(0);
});

test("envoi refusé : la rédaction se rouvre avec le message et l'erreur", async ({ context, page }) => {
  const compose = await newMail(context, page);
  await write(compose, "echec@example.com", "Message à renvoyer", "Texte gardé");
  const [reopened] = await Promise.all([context.waitForEvent("page"), send(compose)]);
  await expect(page.getByText("Message non envoyé", { exact: true })).toBeVisible();
  await expect(reopened.getByLabel("Objet")).toHaveValue("Message à renvoyer");
  await expect(reopened.getByText(/550 destinataire refusé/)).toBeVisible();
  await expect(reopened.getByLabel("Corps du message")).toContainText("Texte gardé");
});

test("envoi sans destinataire : la fenêtre reste ouverte", async ({ context, page }) => {
  const compose = await newMail(context, page);
  await compose.getByLabel("Objet").fill("Sans destinataire");
  await compose.getByRole("button", { name: "Envoyer", exact: true }).click();
  await expect(compose.getByLabel("Objet")).toBeVisible();
  expect(compose.isClosed()).toBe(false);
});

test("F5 : la touche Suppr dans Contacts ne touche pas au message sélectionné", async ({ page }) => {
  await page.getByText("Repas de dimanche").click();
  await page.getByRole("button", { name: "Contacts" }).click();
  // La vue Courrier reste dans la page, cachée : seul le contact visible compte.
  await expect(page.getByRole("button", { name: "Nouveau contact" })).toBeVisible();
  await page.getByText("Sophie Bernard").filter({ visible: true }).first().click();
  await page.keyboard.press("Delete");
  await page.getByRole("button", { name: "Courrier", exact: true }).click();
  // Toujours dans la liste (et encore ouvert dans le volet de lecture).
  await expect(page.getByText("Repas de dimanche").first()).toBeVisible();
  await expect(page.getByText("Déplacé vers la corbeille")).toHaveCount(0);
});

test("F4 : un rendez-vous de plus de 24 h modifié garde ses heures", async ({ page }) => {
  await page.getByRole("button", { name: "Agenda", exact: true }).click();
  // Un rendez-vous existant s'ouvre sur sa fiche ; « Modifier » mène à l'éditeur (lot H1b).
  await page.getByText("Conférence DevOps").first().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "Modifier" }).click();
  await dialog.getByLabel("Lieu").fill("Lyon, salle Rhône");
  await dialog.getByRole("button", { name: "Enregistrer" }).click();
  await expect(dialog).toHaveCount(0);
  // L'agenda est relu après la fermeture de l'éditeur ; la notification suit cette relecture.
  // Sans l'attendre, le clic pouvait ouvrir le rendez-vous d'avant la modification.
  await expect(page.locator(".fui-ToastTitle").getByText("Rendez-vous modifié")).toBeVisible();
  await page.getByText("Conférence DevOps").first().click();
  await expect(dialog.getByText("Lyon, salle Rhône")).toBeVisible();
  await dialog.getByRole("button", { name: "Modifier" }).click();
  await expect(dialog.getByLabel("Lieu")).toHaveValue("Lyon, salle Rhône");
  await expect(dialog.getByLabel("Heure de début")).toHaveValue("09:00");
  await expect(dialog.getByLabel("Heure de fin")).toHaveValue("17:00");
  await expect(dialog.getByLabel("Toute la journée")).not.toBeChecked();
});

test("F12 : abandonner pendant un enregistrement lent ne laisse aucun brouillon", async ({ context, page }) => {
  // Serveur lent : l'enregistrement du brouillon dure deux secondes.
  await page.evaluate(() => localStorage.setItem("librix.demo.lenteur", "2000"));
  const compose = await newMail(context, page);
  await write(compose, "marie.dupont@example.com", "Brouillon abandonné", "À jeter");
  await compose.getByRole("button", { name: "Enregistrer", exact: true }).click();
  await compose.getByRole("button", { name: "Abandonner", exact: true }).click();
  const closed = compose.waitForEvent("close");
  await compose.getByRole("dialog").getByRole("button", { name: "Supprimer" }).click();
  await closed;
  const onServer = await page.evaluate(() => JSON.parse(localStorage.getItem("librix.demo.brouillons") ?? "[]"));
  expect(onServer).toEqual([]);
});

test("G1 : un expéditeur refusé par DMARC est signalé", async ({ page }) => {
  await page.getByText("Action requise : vérifiez votre compte").click();
  await expect(page.getByRole("alert").filter({ hasText: "Expéditeur non vérifié" })).toContainText("banque.example.com");
  await expect(page.getByRole("alert").filter({ hasText: "Expéditeur non vérifié" })).toContainText("(DMARC)");
  // Un expéditeur authentifié n'a pas de bandeau.
  await page.getByText("Repas de dimanche").click();
  await expect(page.getByText("Expéditeur non vérifié")).toHaveCount(0);
});

test("RC2 : le survol d'un message ne change pas la hauteur des lignes", async ({ page }) => {
  const row = page.locator(".list-scroll .msg").first();
  await expect(row).toBeVisible();
  const next = page.locator(".list-scroll .msg").nth(1);
  const before = await next.boundingBox();
  await row.hover();
  await expect(row.locator(".msg-actions")).toBeVisible();
  const after = await next.boundingBox();
  expect(after?.y).toBe(before?.y);
});

test("RC2 : Contacts, la fiche et la barre des lettres à gauche de la grille", async ({ page }) => {
  await page.getByRole("button", { name: "Contacts", exact: true }).click();
  const cards = page.locator(".contacts-cards");
  await cards.getByText("Marie Dupont").click();
  const detail = page.locator(".contact-detail");
  await expect(detail).toBeVisible();
  const x = async (selector: string) => (await page.locator(selector).boundingBox())?.x ?? -1;
  expect(await x(".contacts-list"), "carnets d'abord").toBeLessThan(await x(".contact-detail"));
  expect(await x(".contact-detail"), "fiche avant la grille").toBeLessThan(await x(".contacts-cards"));
  expect(await x(".contacts-letters"), "lettres avant les cartes").toBeLessThan(await x(".contacts-scroll"));
  // Ordre de tabulation : la fiche passe avant la grille, comme à l'écran.
  const order = await page.evaluate(() => {
    const d = document.querySelector(".contact-detail");
    const g = document.querySelector(".contacts-cards");
    return d && g ? d.compareDocumentPosition(g) & Node.DOCUMENT_POSITION_FOLLOWING : 0;
  });
  expect(order, "fiche avant la grille dans le document").toBeTruthy();
});

test("DO : pendant un glisser, un dossier replié s'ouvre après un arrêt, pas au passage, puis se referme", async ({ page }) => {
  const tree = page.getByRole("tree");
  const row = (name: string) => tree.locator(".folder-row", { has: page.locator(".folder-name", { hasText: new RegExp(`^${name}$`) }) });
  const clients = row("Clients");
  const clientA = row("Client A");
  // « Clients » replié : « Client A » caché.
  await expect(clients).toHaveAttribute("aria-expanded", "true");
  await clients.locator(".folder-chevron").click();
  await expect(clientA).toHaveCount(0);

  // Glisser joué par les événements HTML (dragstart, dragover, drop) : le
  // glisser à la souris de Playwright ne les produit pas de façon fiable.
  const list = page.getByRole("listbox", { name: "Messages" });
  const message = list.locator('[draggable="true"]').filter({ hasText: "Pièces manquantes pour la clôture" });
  const dataTransfer = await page.evaluateHandle(() => new DataTransfer());
  await message.dispatchEvent("dragstart", { dataTransfer });
  // Simple passage : rien ne s'ouvre.
  await clients.dispatchEvent("dragover", { dataTransfer });
  await page.waitForTimeout(200);
  await row("Factures").dispatchEvent("dragover", { dataTransfer });
  await page.waitForTimeout(800);
  await expect(clientA).toHaveCount(0);
  // Arrêt sur « Clients » : il s'ouvre, on dépose dans « Client A ».
  await clients.dispatchEvent("dragover", { dataTransfer });
  await expect(clientA).toBeVisible({ timeout: 3000 });
  await clientA.dispatchEvent("dragover", { dataTransfer });
  await clientA.dispatchEvent("drop", { dataTransfer });
  await expect(page.locator(".statusbar").getByText("déplacé vers « Client A »")).toBeVisible();
  // Fin du glisser : « Clients » se referme, son état enregistré n'a pas changé.
  await expect(clientA).toHaveCount(0);
  await expect(clients).toHaveAttribute("aria-expanded", "false");
});

test("E6 : recherche dans tous les dossiers, puis retour à la boîte", async ({ page }) => {
  await expect(page.getByText("Votre relevé d'octobre est disponible")).toBeVisible();
  const search = page.getByPlaceholder("Rechercher partout");
  // Mot du corps du message seulement, pas de son objet.
  await search.fill("justificatifs");
  await search.press("Enter");
  const list = page.getByRole("listbox", { name: "Messages" });
  await expect(list.getByText("Pièces manquantes pour la clôture")).toBeVisible();
  await expect(list.getByText("Votre relevé d'octobre est disponible")).toHaveCount(0);
  await search.press("Escape");
  await expect(page.getByText("Votre relevé d'octobre est disponible")).toBeVisible();
});

test("E6 : déplacer un message vers un dossier d'un autre nom", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await list.getByText("Pièces manquantes pour la clôture").click();
  await page.getByTitle("Déplacer vers").click();
  await page.getByRole("menuitem", { name: "Clients", exact: true }).click();
  // Titre de la notification (le texte est aussi lu par la zone annoncée aux lecteurs d'écran).
  await expect(page.locator(".statusbar").getByText("1 élément déplacé vers « Clients » (OVH pro)")).toBeVisible();
  // Plus dans la boîte de réception unifiée.
  await expect(list.getByText("Pièces manquantes pour la clôture")).toHaveCount(0);
});

test("ET : étiquettes au clic droit, au clavier, dans le volet et la recherche", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  const row = (subject: string) => list.getByRole("option").filter({ hasText: subject });
  // Étiquettes de Thunderbird déjà posées (maquette) : pastilles dans la liste.
  await expect(row("Pièces manquantes pour la clôture").locator(".label-chip")).toHaveText(["Important", "À faire"]);
  // Clic droit › Étiqueter › Travail.
  await list.getByText("Repas de dimanche").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Étiqueter" }).hover();
  await page.getByRole("menuitemcheckbox", { name: "Travail" }).click();
  await expect(row("Repas de dimanche").locator(".label-chip")).toHaveText(["Travail"]);
  // Au clavier : 1 pose « Important », 0 retire tout ; pastilles aussi dans le volet de lecture.
  await list.getByText("Repas de dimanche").click();
  await page.keyboard.press("1");
  await expect(row("Repas de dimanche").locator(".label-chip")).toHaveText(["Important", "Travail"]);
  await expect(page.locator(".reading-labels .label-chip")).toHaveText(["Important", "Travail"]);
  await page.keyboard.press("0");
  await expect(row("Repas de dimanche").locator(".label-chip")).toHaveCount(0);
  // Recherche par le nom de l'étiquette.
  await page.locator(".list-search input").fill("étiquette:Important");
  await page.locator(".list-search input").press("Enter");
  await expect(list.getByRole("option")).toHaveCount(1);
  await expect(row("Pièces manquantes pour la clôture")).toBeVisible();
});

test("PT : me le rappeler plus tard, rangé dans « Plus tard » avec son heure de retour", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await list.getByText("Repas de dimanche").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Me le rappeler plus tard" }).hover();
  await page.getByRole("menuitem", { name: "Demain matin, 8 h" }).click();
  await expect(page.locator(".fui-ToastTitle").getByText("Message mis de côté")).toBeVisible();
  await expect(list.getByText("Repas de dimanche")).toHaveCount(0);
  // Dossier créé dans le compte du message, le message y est avec son heure de retour.
  await page.getByRole("tree").getByText("Plus tard", { exact: true }).first().click();
  await expect(list.getByRole("option").filter({ hasText: "Repas de dimanche" })).toContainText(/Revient/);
});

test("RL : relance d'un message envoyé, rangé dans « À relancer », puis plus suivi", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  const tree = page.getByRole("tree");
  await tree.getByText("Éléments envoyés", { exact: true }).first().click();
  await list.getByText("Compte rendu de la réunion").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Me prévenir si pas de réponse" }).hover();
  await page.getByRole("menuitem", { name: "Dans 3 jours" }).click();
  await expect(page.locator(".fui-ToastTitle").getByText("Relance prévue")).toBeVisible();
  await tree.getByText("À relancer", { exact: true }).click();
  const pane = page.getByRole("region", { name: "À relancer" });
  await expect(pane.getByText("En attente de réponse")).toBeVisible();
  await expect(pane.getByText("Compte rendu de la réunion")).toBeVisible();
  await pane.getByRole("button", { name: "Ne plus suivre" }).click();
  await expect(tree.getByText("À relancer", { exact: true })).toHaveCount(0);
});

test("RL : relance demandée à la rédaction, suivie après l'envoi", async ({ context, page }) => {
  const compose = await newMail(context, page);
  await write(compose, "marie.dupont@example.com", "Proposition de date", "Qu'en pensez-vous ?");
  const relance = compose.getByRole("button", { name: "Relance", exact: true });
  await relance.click();
  await compose.getByRole("menuitem", { name: /Dans une semaine/ }).click();
  await expect(relance).toHaveAttribute("aria-pressed", "true");
  await send(compose);
  await page.getByRole("tree").getByText("À relancer", { exact: true }).click();
  await expect(page.getByRole("region", { name: "À relancer" }).getByText("Proposition de date")).toBeVisible();
});

test("DR : recherche enregistrée, rouverte depuis le volet des dossiers, renommée puis supprimée", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  const tree = page.getByRole("tree");
  const input = page.locator(".list-search input");
  // Au démarrage, le choix du premier dossier (cache, puis serveur) referme
  // toute recherche en cours : on attend que la boîte soit affichée.
  await expect(list.locator(".msg").first()).toBeVisible();
  await expect(page.getByRole("contentinfo")).toContainText("À jour");
  await input.fill("facture");
  await input.press("Enter");
  await expect(page.getByText("Résultats pour « facture »")).toBeVisible();
  await page.getByRole("button", { name: "Enregistrer cette recherche" }).click();
  const dialog = page.getByRole("dialog", { name: "Enregistrer cette recherche" });
  // Nom distinct du dossier « Factures » du compte de démonstration.
  await dialog.getByLabel("Nom").fill("Mes factures");
  await dialog.getByRole("button", { name: "Enregistrer", exact: true }).click();
  await expect(page.locator(".fui-ToastTitle").getByText("Recherche enregistrée")).toBeVisible();
  // Retour à la boîte de réception, puis la recherche rouverte depuis le volet.
  await tree.getByText("Boîte de réception", { exact: true }).first().click();
  await expect(page.getByText("Résultats pour « facture »")).toHaveCount(0);
  await tree.getByText("Mes factures", { exact: true }).click();
  await expect(page.locator(".search-header")).toContainText("Mes factures");
  await expect(list.getByText("Votre facture internet d'octobre")).toBeVisible();
  await expect(page.getByRole("button", { name: "Enregistrer cette recherche" })).toHaveCount(0);
  // Renommer, puis supprimer, au clic droit.
  await tree.getByText("Mes factures", { exact: true }).click({ button: "right" });
  await page.getByRole("menuitem", { name: "Renommer…" }).click();
  await page.getByRole("dialog").getByRole("textbox").fill("Factures reçues");
  await page.getByRole("dialog").getByRole("button", { name: "Renommer", exact: true }).click();
  await expect(tree.getByText("Factures reçues", { exact: true })).toBeVisible();
  await tree.getByText("Factures reçues", { exact: true }).click({ button: "right" });
  // Suppression sans confirmation (lot IF3) : l'avis propose « Annuler », qui la remet.
  await page.getByRole("menuitem", { name: "Supprimer la recherche" }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(tree.getByText("Factures reçues", { exact: true })).toHaveCount(0);
  await expect(page.locator(".search-header")).toHaveCount(0);
  await expect(page.getByText("Recherche supprimée", { exact: true })).toBeVisible();
  await page.getByText("Annuler", { exact: true }).click();
  await expect(tree.getByText("Factures reçues", { exact: true })).toBeVisible();
  // Supprimée pour de bon.
  await tree.getByText("Factures reçues", { exact: true }).click({ button: "right" });
  await page.getByRole("menuitem", { name: "Supprimer la recherche" }).click();
  await expect(tree.getByText("Factures reçues", { exact: true })).toHaveCount(0);
});

test("GR : un groupe tapé dans « À » se remplace par les adresses de ses membres", async ({ context, page }) => {
  const compose = await newMail(context, page);
  const to = compose.getByPlaceholder("Nom ou adresse");
  await to.fill("équipe");
  await compose.getByRole("option", { name: /Équipe projet/ }).click();
  await expect(to).toHaveValue("s.bernard@client-a.example.com; julien.petit@client-b.example.com; pmo@client-a.example.com; ");
});

test("GR : groupe créé dans Contacts, membres ajoutés puis retiré", async ({ page }) => {
  await page.getByRole("button", { name: "Contacts" }).click();
  await page.getByRole("button", { name: "Nouveau groupe" }).click();
  await page.getByLabel("Nom du groupe").fill("Voisins");
  const add = page.getByRole("textbox", { name: "Ajouter un membre" });
  await add.fill("marie");
  await page.getByRole("option", { name: /Marie Dupont/ }).click();
  // Une adresse sans fiche s'ajoute telle quelle.
  await add.fill("voisin@example.org");
  await add.press("Enter");
  await expect(page.getByText("Membres (2)")).toBeVisible();
  await page.getByRole("button", { name: "Enregistrer", exact: true }).click();
  await expect(page.locator(".fui-ToastTitle").getByText("Groupe enregistré")).toBeVisible();
  await expect(page.getByText("Groupe, 2 membres").filter({ visible: true })).toBeVisible();
  await page.getByRole("button", { name: "Retirer voisin@example.org du groupe" }).click();
  await expect(page.getByText("Membres (1)")).toBeVisible();
});

test("AB : absence écrite sur le serveur qui l'offre, puis signalée dans la barre d'état", async ({ page }) => {
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "Absence", exact: true }).click();
  await settings.getByLabel("Compte", { exact: true }).selectOption({ label: "OVH pro" });
  await expect(settings.getByText(/Librix Mail répond donc lui-même/)).toHaveCount(0);
  await settings.getByLabel("Répondre automatiquement aux messages reçus").check();
  await settings.getByRole("textbox", { name: "Message", exact: true }).fill("Je suis absent jusqu'au 5 janvier.");
  await settings.getByRole("button", { name: "Enregistrer sur le serveur" }).click();
  await expect(settings.getByText("Absence enregistrée sur le serveur.")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator(".statusbar").getByText("Absence active")).toBeVisible();
});

test("AC : serveur sans répondeur, Librix Mail répond lui-même une fois par expéditeur", async ({ page }) => {
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "Absence", exact: true }).click();
  // Compte sans service : la raison, et l'avertissement « tant qu'il est ouvert ».
  await expect(settings.getByText(/ne propose pas de réponse d'absence/)).toBeVisible();
  await expect(settings.getByText(/Librix Mail répond donc lui-même/)).toBeVisible();
  await expect(settings.getByText(/Une seule réponse par expéditeur pendant toute l'absence/)).toBeVisible();
  await expect(settings.getByText("Tous les expéditeurs")).toHaveCount(0);
  await expect(settings.getByText("Marie Durand <marie@example.com>")).toBeVisible();
  await settings.getByLabel("Répondre automatiquement aux messages reçus").check();
  await settings.getByRole("textbox", { name: "Message", exact: true }).fill("Je suis absent jusqu'au 5 janvier.");
  await settings.getByRole("button", { name: "Enregistrer", exact: true }).click();
  await expect(settings.getByText("Absence enregistrée : Librix Mail répondra tant qu'il reste ouvert.")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator(".statusbar").getByText("Absence active")).toBeVisible();
});

test("AR : demande d'accusé de lecture, envoyé une fois, puis plus de question", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await list.getByText("Pièces manquantes pour la clôture").click();
  const bar = page.getByText("L'expéditeur demande un accusé de lecture, à envoyer à compta@cabinet.example.fr.");
  await expect(bar).toBeVisible();
  await page.getByRole("button", { name: "Envoyer l'accusé" }).click();
  await expect(page.locator(".fui-ToastTitle").getByText("Accusé de lecture envoyé")).toBeVisible();
  await expect(bar).toHaveCount(0);
  // Rouvert : la question n'est plus posée.
  await list.getByText("Repas de dimanche").click();
  await list.getByText("Pièces manquantes pour la clôture").click();
  await expect(page.locator(".reading-subject")).toHaveText("Pièces manquantes pour la clôture");
  await expect(bar).toHaveCount(0);
});

test("DS : se désabonner d'une liste par courrier, après confirmation, puis plus de bandeau", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await list.getByText(/Organisation de la kermesse/).click();
  const bar = page.getByText("Ce message vient d'une liste de diffusion qui permet de se désabonner.");
  await expect(bar).toBeVisible();
  await page.getByRole("button", { name: "Se désabonner" }).click();
  await expect(page.getByText("Un message de désabonnement va partir vers sortir@ape.example.org, depuis ce compte.")).toBeVisible();
  await page.getByRole("button", { name: "Envoyer", exact: true }).click();
  await expect(page.locator(".fui-ToastTitle").getByText("Désabonnement demandé")).toBeVisible();
  await expect(bar).toHaveCount(0);
});

test("AP : aperçu d'une image jointe dans sa propre fenêtre, puis taille réelle", async ({ context, page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await list.getByText(/Réunion de lancement du projet de refonte/).click();
  // L'application du système reste proposée à côté de l'aperçu.
  await expect(page.getByRole("button", { name: "Ouvrir plan-de-salle.png avec l'application par défaut" })).toBeVisible();
  const [preview] = await Promise.all([context.waitForEvent("page"), page.getByTitle("Aperçu de plan-de-salle.png").click()]);
  const image = preview.getByRole("img", { name: "Image jointe" });
  await expect(image).toBeVisible();
  await expect.poll(() => image.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBe(48);
  await expect(image).toHaveAttribute("src", /^blob:/);
  const actual = preview.getByRole("button", { name: "Taille réelle" });
  await actual.click();
  await expect(actual).toHaveAttribute("aria-pressed", "true");
});

test("AP : aperçu d'un PDF joint avec pdf.js, sans aucune requête hors de l'application", async ({ context, page, baseURL }) => {
  const outside: string[] = [];
  const own = `${baseURL}/`;
  context.on("request", (r) => {
    const url = r.url();
    if (!url.startsWith(own) && !url.startsWith("blob:") && !url.startsWith("data:")) outside.push(url);
  });
  const list = page.getByRole("listbox", { name: "Messages" });
  await list.getByRole("option").filter({ hasText: "Devis pour l'audit d'architecture" }).first().click();
  const [preview] = await Promise.all([context.waitForEvent("page"), page.getByTitle("Aperçu de cahier-des-charges.pdf").click()]);
  // Nouvelle fenêtre et pdf.js à charger : lent sur un agent chargé, comme la rédaction.
  await expect(preview.getByText("Page 1 sur 1")).toBeVisible({ timeout: 20_000 });
  await expect(preview.locator(".pdfViewer .page canvas")).toBeVisible();
  await expect(preview.locator(".textLayer")).toContainText("Cahier des charges");
  const zoom = preview.locator(".preview-zoom");
  const before = await zoom.textContent();
  await preview.getByRole("button", { name: "Zoom avant" }).click();
  await expect(zoom).not.toHaveText(before ?? "");
  expect(outside).toEqual([]);
});

test("AR : demander un accusé de lecture depuis la rédaction", async ({ context, page }) => {
  const compose = await newMail(context, page);
  const toggle = compose.getByRole("button", { name: "Accusé de lecture" });
  await expect(toggle).toHaveAttribute("aria-pressed", "false");
  await toggle.click();
  await expect(toggle).toHaveAttribute("aria-pressed", "true");
});

test("TA : tâches de l'agenda, ajout rapide, terminer, modifier", async ({ page }) => {
  await page.getByRole("button", { name: "Agenda", exact: true }).first().click();
  const panel = page.getByRole("region", { name: "Tâches" });
  await expect(panel.getByRole("button", { name: /Envoyer le devis à Julien/ })).toBeVisible();
  // La liste de tâches seule n'est pas proposée comme agenda de rendez-vous.
  await expect(page.locator(".cal-group").getByText("Tâches pro")).toHaveCount(0);
  // Ajout rapide.
  await panel.getByRole("textbox", { name: "Nouvelle tâche" }).fill("Appeler le cabinet");
  await panel.getByRole("textbox", { name: "Nouvelle tâche" }).press("Enter");
  await expect(panel.getByRole("button", { name: "Appeler le cabinet" })).toBeVisible();
  // Terminer : elle passe dans les terminées, masquées. Un clic simple :
  // `check()` attendrait la case cochée, mais la ligne quitte la liste aussitôt.
  await panel.getByRole("checkbox", { name: "Terminer « Appeler le cabinet »" }).click();
  await expect(panel.getByRole("button", { name: "Appeler le cabinet" })).toHaveCount(0);
  await panel.getByRole("button", { name: "Afficher les tâches terminées (2)" }).click();
  await expect(panel.getByRole("button", { name: "Appeler le cabinet" })).toBeVisible();
  // Modifier le titre.
  await panel.getByRole("button", { name: /Relire le cahier des charges/ }).click();
  const dialog = page.getByRole("dialog", { name: "Modifier la tâche" });
  await dialog.getByRole("textbox", { name: "Titre" }).fill("Relire et annoter le cahier des charges");
  await dialog.getByRole("button", { name: "Enregistrer" }).click();
  await expect(panel.getByRole("button", { name: /Relire et annoter/ })).toBeVisible();
});

test("AG : colonne Agenda de la semaine, gardée, et agenda ouvert sur un jour", async ({ page }) => {
  await page.getByRole("button", { name: "Agenda de la semaine" }).click();
  const column = page.getByRole("complementary", { name: "Agenda de la semaine" });
  await expect(column.getByRole("button", { name: /Point d'avancement CI\/CD/ })).toBeVisible();
  // Tâches en cours sous la semaine.
  await expect(column.getByRole("region", { name: "Tâches" }).getByRole("button", { name: /Envoyer le devis à Julien/ })).toBeVisible();
  // Semaine suivante, puis retour.
  // Petit mois avec les numéros de semaine ; un mois plus loin, une semaine
  // choisie s'affiche dans la colonne.
  const month = column.getByRole("navigation", { name: "Mois à venir" });
  await month.getByRole("button", { name: "Mois suivant" }).click();
  await month.getByRole("button", { name: /^Semaine \d+$/ }).nth(2).click();
  await expect(column.getByRole("button", { name: /Point d'avancement CI\/CD/ })).toHaveCount(0);
  await expect(column.getByTitle("Revenir à cette semaine")).toBeEnabled();
  await column.getByTitle("Revenir à cette semaine").click();
  await expect(column.getByRole("button", { name: /Point d'avancement CI\/CD/ })).toBeVisible();
  // Le titre devient la période affichée ; son infobulle propose le retour.
  await column.getByRole("button", { name: "Semaine suivante" }).click();
  await expect(column.getByRole("button", { name: /Point d'avancement CI\/CD/ })).toHaveCount(0);
  await expect(column.getByTitle("Revenir à cette semaine")).toBeEnabled();
  await column.getByTitle("Revenir à cette semaine").click();
  await expect(column.getByRole("button", { name: /Point d'avancement CI\/CD/ })).toBeVisible();
  // Tous les rendez-vous, les tâches juste après ; la séparation remontée au
  // clavier réduit la semaine et laisse plus de place aux tâches.
  const tasks = column.locator(".agenda-column-tasks");
  const before = (await tasks.boundingBox())?.height ?? 0;
  await column.getByRole("button", { name: "Séparation entre la semaine et les tâches" }).press("ArrowUp");
  await expect.poll(async () => (await tasks.boundingBox())?.height ?? 0).toBeGreaterThan(before);
  // Puis redescendue plus bas que la fin des rendez-vous : les tâches rétrécissent.
  await column.getByRole("button", { name: "Séparation entre la semaine et les tâches" }).press("Shift+ArrowDown");
  await column.getByRole("button", { name: "Séparation entre la semaine et les tâches" }).press("Shift+ArrowDown");
  await expect.poll(async () => (await tasks.boundingBox())?.height ?? 0).toBeLessThan(before);
  // Choix gardé au redémarrage.
  await page.reload();
  await expect(column).toBeVisible();
  // Clic sur un rendez-vous : l'agenda s'ouvre, la colonne n'est plus à l'écran.
  await column.getByRole("button", { name: /Point d'avancement CI\/CD/ }).click();
  await expect(page.locator(".cal-title")).toBeVisible();
  await expect(column).toBeHidden();
  // Retour au courrier : la colonne y est toujours ; elle se masque par son bouton.
  await page.getByRole("button", { name: "Courrier", exact: true }).click();
  await column.getByRole("button", { name: "Masquer l'agenda" }).click();
  await expect(column).toHaveCount(0);
});

test("AG : À propos › Rechercher une mise à jour", async ({ page }) => {
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "À propos" }).click();
  await settings.getByRole("button", { name: "Rechercher une mise à jour" }).click();
  await expect(settings.getByText("Librix Mail est à jour.")).toBeVisible();
  // Version publiée (aperçu : `?nouvelle-version`) : la fenêtre de mise à jour, tout de suite.
  await page.goto("/?nouvelle-version");
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  await page.getByRole("dialog", { name: "Paramètres" }).getByRole("button", { name: "À propos" }).click();
  await page.getByRole("button", { name: "Rechercher une mise à jour" }).click();
  const dialog = page.getByRole("dialog", { name: "Nouvelle version disponible" });
  await expect(dialog).toBeVisible();
  await dialog.getByRole("button", { name: "Plus tard" }).click();
  await expect(dialog).toHaveCount(0);
});

test("Q : clic droit › Déplacer, recherche parmi les dossiers puis dossier récent", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await list.getByText("Pièces manquantes pour la clôture").click({ button: "right" });
  // Survol de « Déplacer » : le sous-menu s'ouvre à droite, sans clic ;
  // aucun dossier récent au départ.
  await page.getByRole("menuitem", { name: "Déplacer", exact: true }).hover();
  const folders = page.getByRole("listbox", { name: "Dossiers" });
  await expect(folders.getByText("Tapez le nom d'un dossier pour le trouver.")).toBeVisible();
  await expect(page.getByRole("button", { name: "Créer un dossier…" })).toBeVisible();
  // Survol d'une autre entrée : le sous-menu disparaît, puis revient.
  await page.getByRole("menuitem", { name: "Enregistrer (.eml)" }).hover();
  await expect(folders).toHaveCount(0);
  await page.getByRole("menuitem", { name: "Déplacer", exact: true }).hover();
  await page.getByRole("textbox", { name: "Rechercher un dossier" }).fill("LIENTS");
  // « Client A » ne contient pas « lients » : un seul dossier reste.
  await expect(folders.getByRole("option")).toHaveCount(1);
  await page.keyboard.press("Enter");
  await expect(page.locator(".statusbar").getByText("1 élément déplacé vers « Clients » (OVH pro)")).toBeVisible();
  await expect(list.getByText("Pièces manquantes pour la clôture")).toHaveCount(0);
  // Au clic droit suivant, « Clients » est dans les récents.
  await list.getByText("Repas de dimanche").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Déplacer", exact: true }).hover();
  await expect(folders.getByRole("option", { name: /^Clients/ })).toBeVisible();
});

test("Q : clic droit › Déplacer, le nom du dossier se tape aussitôt, sans cliquer dans la recherche", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await list.getByText("Pièces manquantes pour la clôture").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Déplacer", exact: true }).hover();
  const search = page.getByRole("textbox", { name: "Rechercher un dossier" });
  await expect(search).toBeVisible();
  await expect(search).not.toBeFocused();
  await page.keyboard.type("lients");
  await expect(search).toBeFocused();
  await expect(search).toHaveValue("lients");
  await expect(page.getByRole("listbox", { name: "Dossiers" }).getByRole("option")).toHaveCount(1);
});

test("Q : Créer un dossier depuis Déplacer, nom repris de la recherche et compte au choix", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await list.getByText("Repas de dimanche").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Déplacer", exact: true }).hover();
  await page.getByRole("textbox", { name: "Rechercher un dossier" }).fill("Projet X");
  await page.getByRole("button", { name: "Créer un dossier…" }).click();
  const dialog = page.getByRole("dialog", { name: "Nouveau dossier" });
  await expect(dialog.getByRole("textbox", { name: "Nom du dossier" })).toHaveValue("Projet X");
  // Compte du message par défaut, un autre au choix.
  const account = dialog.getByRole("combobox", { name: "Dans le compte" });
  await expect(account).toHaveValue("perso");
  await account.selectOption({ label: "OVH pro" });
  await expect(account).toHaveValue("pro");
  await dialog.getByRole("button", { name: "Annuler" }).click();
  await expect(dialog).toHaveCount(0);
});

test("E6 : paramètres et licences chargés à la demande", async ({ page }) => {
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await expect(settings.getByRole("heading", { name: "Paramètres" })).toBeVisible();
  await settings.getByRole("button", { name: "À propos" }).click();
  await expect(settings.getByText(/Librix Mail utilise \d+ bibliothèques open source/)).toBeVisible();
  await settings.getByRole("button", { name: "Fermer" }).click();
  await expect(settings).toHaveCount(0);
  // Rouverts : la fenêtre déjà chargée revient aussitôt.
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  await expect(page.getByRole("dialog", { name: "Paramètres" })).toBeVisible();
});

test("T : Paramètres › Général, réglages courts côte à côte", async ({ page }) => {
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "Général" }).click();
  const top = async (name: string) => (await settings.locator("legend", { hasText: name }).boundingBox())?.y ?? -1;
  const left = async (name: string) => (await settings.locator("legend", { hasText: name }).boundingBox())?.x ?? -1;
  await expect(settings.locator("legend", { hasText: "Volet de lecture" })).toBeVisible();
  const pairs = [
    ["Apparence", "Volet de lecture"],
    ["Rédaction", "Contacts"],
  ];
  for (const [a, b] of pairs) {
    // Mesure répétée : pendant l'animation d'ouverture du dialogue, les positions bougent encore.
    await expect.poll(async () => Math.abs((await top(a)) - (await top(b))), { message: `${a} et ${b} sur la même ligne` }).toBeLessThan(4);
    expect(await left(b), `${b} à droite de ${a}`).toBeGreaterThan(await left(a));
  }
  // Rédaction et Contacts de même largeur.
  const width = async (name: string) =>
    (await settings.locator("fieldset", { has: page.locator("legend", { hasText: name }) }).boundingBox())?.width ?? -1;
  expect(Math.abs((await width("Rédaction")) - (await width("Contacts"))), "même largeur").toBeLessThan(2);
  // Langue, Date et heure, Arrière-plan et Mises à jour restent seuls sur leur ligne.
  expect(await top("Date et heure")).toBeGreaterThan(await top("Langue"));
  expect(await top("Mises à jour")).toBeGreaterThan(await top("Arrière-plan"));
});

test("IFT : thèmes Graphite et Brume, effet immédiat, police du système", async ({ page }) => {
  const root = page.locator("html");
  const token = (name: string) =>
    page.locator("#root > .provider").evaluate((el, n) => getComputedStyle(el).getPropertyValue(n).trim(), name);
  // Classique par défaut.
  await expect(root).toHaveAttribute("data-lx-theme", "classic");
  const classicFont = await token("--fontFamilyBase");
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "Général" }).click();
  const choice = settings.getByLabel("Thème", { exact: true });
  await expect(choice).toHaveValue("classic");

  await choice.selectOption({ label: "Graphite" });
  await expect(root).toHaveAttribute("data-lx-theme", "graphite");
  // Les trois thèmes ont la police du système.
  expect(await token("--fontFamilyBase")).toBe(classicFont);
  expect(await token("--borderRadiusMedium")).toBe("3px");
  expect(await token("--colorNeutralBackground2")).toBe("#ecece9");
  expect(await page.evaluate(() => localStorage.getItem("librix.themeName"))).toBe("graphite");

  await choice.selectOption({ label: "Brume" });
  await expect(root).toHaveAttribute("data-lx-theme", "mist");
  expect(await token("--fontFamilyBase")).toBe(classicFont);
  expect(await token("--borderRadiusMedium")).toBe("12px");
  // Avatars en carré arrondi, dans la liste comme dans les paramètres.
  const radius = await page.locator(".msg-avatar").first().evaluate((el) => getComputedStyle(el).borderTopLeftRadius);
  expect(radius).toBe("38%");

  // Sombre et Brume se combinent.
  await settings.getByRole("radio", { name: "Sombre" }).click();
  expect(await token("--colorNeutralBackground1")).toBe("#18283a");

  // Retour à Classique.
  await choice.selectOption({ label: "Classique" });
  await expect(root).toHaveAttribute("data-lx-theme", "classic");
  expect(await token("--fontFamilyBase")).toBe(classicFont);
});

test("T : « Nouvelle version disponible », trois boutons sur une ligne", async ({ page }) => {
  await page.clock.install();
  await page.goto("/?nouvelle-version");
  // Application affichée : le premier essai est programmé, une minute après.
  await expect(page.getByRole("button", { name: "Nouveau courrier" })).toBeVisible();
  await page.clock.fastForward(61_000);
  const dialog = page.getByRole("dialog", { name: "Nouvelle version disponible" });
  await expect(dialog).toBeVisible();
  // Lot RC3 : lettres écartées, comme avec la police plus large du Flatpak (où
  // « Ignorer cette version » était coupé et passait sous « Plus tard »).
  await page.addStyleTag({ content: ".update-dialog .fui-Button { letter-spacing: 0.08em; }" });
  const names = ["Ignorer cette version", "Plus tard", "Voir la version"];
  const boxes = await Promise.all(names.map((name) => dialog.getByRole("button", { name }).boundingBox()));
  const tops = boxes.map((b) => b?.y ?? -1);
  const heights = boxes.map((b) => b?.height ?? 999);
  expect(Math.max(...tops) - Math.min(...tops), `boutons sur une ligne : ${tops}`).toBeLessThan(4);
  expect(Math.max(...heights), `libellés sur une ligne : ${heights}`).toBeLessThan(40);
  // Aucun libellé coupé, aucun bouton par-dessus un autre, tous dans la fenêtre.
  const clipped = await dialog.getByRole("button").evaluateAll((buttons) =>
    buttons.filter((b) => b.scrollWidth > b.clientWidth + 1).map((b) => b.textContent?.trim() ?? ""),
  );
  expect(clipped).toEqual([]);
  const spans = boxes
    .map((b, i) => ({ name: names[i], left: b?.x ?? 0, right: (b?.x ?? 0) + (b?.width ?? 0) }))
    .sort((a, b) => a.left - b.left);
  for (let i = 1; i < spans.length; i++) {
    expect(spans[i].left, `${spans[i - 1].name} puis ${spans[i].name}`).toBeGreaterThanOrEqual(spans[i - 1].right);
  }
  const surface = await page.locator(".update-dialog").boundingBox();
  expect(spans[0].left).toBeGreaterThanOrEqual(surface?.x ?? 0);
  expect(spans[spans.length - 1].right).toBeLessThanOrEqual((surface?.x ?? 0) + (surface?.width ?? 0));
  await dialog.getByRole("button", { name: "Plus tard" }).click();
  await expect(dialog).toHaveCount(0);
});

test("T : signatures mise en forme et en texte simple, chacune dans son format", async ({ page, context }) => {
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "Courrier" }).click();
  await settings.getByRole("textbox", { name: "Signature mise en forme (messages en HTML)" }).click();
  await page.keyboard.type("Camille, signature mise en forme");
  // Une seule zone : la bascule « Texte » montre la signature en texte simple.
  await settings.getByRole("radio", { name: "Texte" }).click();
  await settings.getByLabel("Signature en texte simple (messages en texte brut)").fill("Camille, signature texte");
  await settings.getByRole("radio", { name: "HTML" }).click();
  await expect(settings.getByRole("textbox", { name: "Signature mise en forme (messages en HTML)" })).toContainText("Camille, signature mise en forme");
  await settings.getByRole("button", { name: "Enregistrer les signatures" }).click();
  await expect(settings.getByText("Enregistrée")).toBeVisible();
  await settings.getByRole("button", { name: "Fermer" }).click();

  const compose = await newMail(context, page);
  const body = compose.getByLabel("Corps du message");
  await expect(body).toContainText("Camille, signature mise en forme");
  await compose.getByRole("radio", { name: "Texte" }).click();
  await expect(body).toContainText("Camille, signature texte");
  await expect(body).not.toContainText("mise en forme");
});

test("T2 : signature collée en code HTML, nettoyée en revenant à la mise en forme", async ({ page }) => {
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "Courrier" }).click();
  await settings.getByRole("button", { name: "Code HTML" }).click();
  await settings
    .getByLabel("Code HTML de la signature")
    .fill('<p><b>Camille Martin</b><br><a href="https://exemple.fr">exemple.fr</a></p><script>alert(1)</script><img src="https://pisteur.example/p.png">');
  await settings.getByRole("button", { name: "Code HTML" }).click();
  const html = settings.getByRole("textbox", { name: "Signature mise en forme (messages en HTML)" });
  await expect(html.locator("b")).toHaveText("Camille Martin");
  await expect(html.getByRole("link", { name: "exemple.fr" })).toBeVisible();
  await expect(html.locator("script, img")).toHaveCount(0);
});

test("T3 : signature d'office selon le type de message, et bouton « Signature » de la rédaction", async ({ context, page }) => {
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "Courrier" }).click();
  await settings.getByRole("textbox", { name: "Signature mise en forme (messages en HTML)" }).click();
  await page.keyboard.type("Camille, signature T3");
  await settings.getByRole("button", { name: "Enregistrer les signatures" }).click();
  await settings.getByRole("checkbox", { name: "réponses", exact: true }).uncheck();
  await expect(settings.getByRole("checkbox", { name: "transferts", exact: true })).toBeChecked();
  await settings.getByRole("button", { name: "Fermer" }).click();

  await page.getByText("Repas de dimanche").click();
  const [reply] = await Promise.all([
    context.waitForEvent("page"),
    page.getByRole("button", { name: "Répondre", exact: true }).first().click(),
  ]);
  const body = reply.getByLabel("Corps du message");
  await expect(body).toContainText("On se retrouve à 12 h 30 dimanche ?");
  await expect(body).not.toContainText("Camille, signature T3");
  // Insérée à la demande, une seule fois même en cliquant deux fois.
  await reply.getByRole("button", { name: "Insérer la signature" }).click();
  await expect(body).toContainText("Camille, signature T3");
  await reply.getByRole("button", { name: "Insérer la signature" }).click();
  await expect(body.locator("[data-signature]")).toHaveCount(1);
});

test("T4 : plusieurs signatures par compte, celle par défaut ajoutée d'office, les autres au choix", async ({ context, page }) => {
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "Courrier" }).click();
  const editor = settings.getByRole("textbox", { name: "Signature mise en forme (messages en HTML)" });
  await editor.click();
  await page.keyboard.type("Camille, signature perso");
  await settings.getByRole("button", { name: "Renommer cette signature" }).click();
  await settings.getByLabel("Nom de la signature").fill("Perso");
  await page.keyboard.press("Enter");
  await settings.getByRole("button", { name: "Nouvelle signature" }).click();
  await expect(editor).toHaveText("");
  await editor.click();
  await page.keyboard.type("Camille Martin, société");
  // Renommer par double-clic dans la liste.
  await settings.getByRole("listbox", { name: "Signatures du compte" }).getByRole("option", { name: "Signature 2", exact: true }).dblclick();
  await settings.getByLabel("Nom de la signature").fill("Pro");
  await page.keyboard.press("Enter");
  await settings.getByRole("button", { name: "Signature par défaut" }).click();
  // Revenir à la première : son contenu est gardé.
  const list = settings.getByRole("listbox", { name: "Signatures du compte" });
  await list.getByRole("option", { name: "Perso", exact: true }).click();
  await expect(editor).toHaveText("Camille, signature perso");
  await settings.getByRole("button", { name: "Enregistrer les signatures" }).click();
  await expect(settings.getByText("Enregistrée")).toBeVisible();
  // Cinq au plus.
  for (let i = 0; i < 3; i++) await settings.getByRole("button", { name: "Nouvelle signature" }).click();
  await expect(list.getByRole("option")).toHaveCount(5);
  await expect(settings.getByRole("button", { name: "Nouvelle signature" })).toBeDisabled();
  await settings.getByRole("button", { name: "Fermer" }).click();
  // Les trois signatures vides ajoutées depuis l'enregistrement : abandonnées, à la demande (lot IF6b).
  await page.getByRole("dialog", { name: "Modifications non enregistrées" }).getByRole("button", { name: "Abandonner" }).click();

  const compose = await newMail(context, page);
  const body = compose.getByLabel("Corps du message");
  await expect(body).toContainText("Camille Martin, société");
  await compose.getByRole("button", { name: "Insérer une signature" }).click();
  await compose.getByRole("menuitem", { name: "Perso" }).click();
  await expect(body).toContainText("Camille, signature perso");
  await expect(body).not.toContainText("société");
  await expect(body.locator("[data-signature]")).toHaveCount(1);
});

test("T5 : rubrique Sécurité avec les certificats S/MIME, plus dans Courrier", async ({ page }) => {
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "Courrier" }).click();
  await expect(settings.locator("legend", { hasText: "Pièces jointes" })).toBeVisible();
  await expect(settings.locator("legend", { hasText: "Certificats des correspondants (S/MIME)" })).toHaveCount(0);
  await settings.getByRole("button", { name: "Sécurité" }).click();
  await expect(settings.locator("legend", { hasText: "Signature S/MIME de vos messages" })).toBeVisible();
  await expect(settings.locator("legend", { hasText: "Certificats des correspondants (S/MIME)" })).toBeVisible();
  await expect(settings.getByLabel("Compte", { exact: true })).toBeVisible();
});

test("V : raccourcis clavier de la liste, du volet de lecture et de l'aide", async ({ context, page }) => {
  await page.getByText("Repas de dimanche").click();
  const list = page.getByRole("listbox", { name: "Messages" });
  const selected = list.locator("[role='option'][aria-selected='true']");
  await expect(selected).toContainText("Repas de dimanche");
  // J et K : message suivant, puis précédent.
  await page.keyboard.press("j");
  await expect(selected).toHaveCount(1);
  await expect(selected).not.toContainText("Repas de dimanche");
  await page.keyboard.press("k");
  await expect(selected).toContainText("Repas de dimanche");
  // R : réponse au message ouvert, une fois affiché dans le volet de lecture.
  await expect(page.frameLocator("iframe").first().locator("body")).toContainText("On se retrouve à 12 h 30 dimanche ?");
  const [reply] = await Promise.all([context.waitForEvent("page"), page.keyboard.press("r")]);
  await expect(reply.getByLabel("Corps du message")).toContainText("On se retrouve à 12 h 30 dimanche ?");
  await reply.close();
  // « ? » : aide, fermée par Échap.
  await page.keyboard.press("?");
  const help = page.getByRole("dialog", { name: "Raccourcis clavier" });
  await expect(help).toBeVisible();
  await expect(help).toContainText("Répondre à tous");
  await page.keyboard.press("Escape");
  await expect(help).toHaveCount(0);
  // Aussi par le bouton de la colonne de gauche.
  await page.getByRole("button", { name: "Raccourcis clavier" }).click();
  await expect(help).toBeVisible();
  await help.getByRole("button", { name: "Fermer" }).click();
  await expect(help).toHaveCount(0);
  // « / » : recherche ; les lettres tapées y restent du texte.
  await page.keyboard.press("/");
  await page.keyboard.type("rjm");
  await expect(page.locator(".list-search input")).toHaveValue("rjm");
});

test("IFP : palette de commandes, recherche, exécution, raison d'une commande indisponible", async ({ context, page }) => {
  await page.getByText("Repas de dimanche").click();
  await expect(page.frameLocator("iframe").first().locator("body")).toContainText("On se retrouve à 12 h 30 dimanche ?");
  const palette = page.getByRole("dialog", { name: "Palette de commandes" });
  const field = palette.getByRole("combobox", { name: "Rechercher une commande" });
  const options = palette.getByRole("option");
  // Ctrl+K : la palette, le champ de recherche prêt ; chaque commande rappelle son raccourci.
  await page.keyboard.press("Control+k");
  await expect(field).toBeFocused();
  await expect(options.filter({ hasText: "Archiver" }).locator("kbd")).toHaveText("A");
  // Sans accents ni majuscules ; la première proposition est celle qu'Entrée exécute.
  await field.fill("repondre");
  await expect(options).toHaveCount(2);
  await expect(options.first()).toHaveAttribute("aria-selected", "true");
  const [reply] = await Promise.all([context.waitForEvent("page"), page.keyboard.press("Enter")]);
  await expect(reply.getByLabel("Corps du message")).toContainText("On se retrouve à 12 h 30 dimanche ?");
  await reply.close();
  await expect(palette).toHaveCount(0);
  // Flèches dans la liste, puis Entrée ; Ctrl+K aussi depuis un champ de saisie.
  await page.keyboard.press("/");
  await page.keyboard.press("Control+k");
  await field.fill("a");
  await page.keyboard.press("ArrowDown");
  await expect(options.nth(1)).toHaveAttribute("aria-selected", "true");
  await field.fill("agenda");
  await expect(options).toHaveCount(1);
  await page.keyboard.press("Enter");
  await expect(page.locator(".calendar-view")).toBeVisible();
  // Hors du courrier : « Archiver » reste affichée, avec la raison ; Entrée n'y fait rien.
  await page.keyboard.press("Control+k");
  await field.fill("archiver");
  await expect(options).toHaveCount(1);
  await expect(options.first()).toHaveAttribute("aria-disabled", "true");
  await expect(options.first()).toContainText("Disponible dans le courrier");
  await page.keyboard.press("Enter");
  await expect(palette).toBeVisible();
  await field.fill("zzz");
  await expect(palette.getByText("Aucune commande ne correspond")).toBeVisible();
  // Les réglages ; pas de palette par-dessus une autre fenêtre ; Échap ferme.
  await field.fill("parametres");
  await page.keyboard.press("Enter");
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await expect(settings).toBeVisible();
  await page.keyboard.press("Control+k");
  await expect(palette).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(settings).toHaveCount(0);
  await page.keyboard.press("Control+k");
  await expect(field).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(palette).toHaveCount(0);
});

test("IF2 : F6 et Maj+F6 passent de zone en zone", async ({ page }) => {
  const zone = () =>
    page.evaluate(() => {
      const active = document.activeElement;
      return [".navrail", ".folder-pane", ".pane.message-list", ".pane.reading"].find((s) => active?.closest(s)) ?? null;
    });
  await page.locator(".list-scroll[role='listbox']").focus();
  expect(await zone()).toBe(".pane.message-list");
  await page.keyboard.press("Shift+F6");
  expect(await zone()).toBe(".folder-pane");
  await page.keyboard.press("Shift+F6");
  expect(await zone()).toBe(".navrail");
  await page.keyboard.press("F6");
  expect(await zone()).toBe(".folder-pane");
  await page.keyboard.press("F6");
  expect(await zone()).toBe(".pane.message-list");
  // Depuis un champ de saisie aussi.
  await page.locator(".list-search input").focus();
  await page.keyboard.press("Shift+F6");
  expect(await zone()).toBe(".folder-pane");
});

test("IF2 : menu contextuel au clavier, raccourcis rappelés, focus rendu à la liste", async ({ page }) => {
  await page.getByText("Repas de dimanche").click();
  const list = page.locator(".list-scroll[role='listbox']");
  await list.focus();
  await page.keyboard.press("Shift+F10");
  const menu = page.getByRole("menu");
  await expect(menu.getByRole("menuitem", { name: "Ouvrir dans une fenêtre" })).toBeFocused();
  await page.keyboard.press("End");
  const remove = menu.getByRole("menuitem", { name: "Supprimer" });
  await expect(remove).toBeFocused();
  await expect(remove).toHaveAttribute("aria-keyshortcuts", "Delete");
  await expect(remove.locator(".context-keys")).toHaveText("Suppr");
  await page.keyboard.press("Home");
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByRole("menuitem", { name: /Marquer comme/ })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(list).toBeFocused();
});

test("IF2 : liste des contacts, un seul arrêt de tabulation et flèches", async ({ page }) => {
  await page.getByRole("button", { name: "Contacts" }).click();
  const rows = page.locator(".contact-row");
  await expect(rows.first()).toBeVisible();
  await expect(page.locator('.contact-row[tabindex="0"]')).toHaveCount(1);
  await rows.first().focus();
  await page.keyboard.press("ArrowDown");
  await expect(rows.nth(1)).toBeFocused();
  await page.keyboard.press("End");
  await expect(rows.last()).toBeFocused();
  await page.keyboard.press("Home");
  await expect(rows.first()).toBeFocused();
});

test("IF2 : agenda, créneau choisi à la souris puis Entrée ou double-clic", async ({ page }) => {
  await page.getByRole("button", { name: "Agenda", exact: true }).click();
  const day = page.locator(".cal-day").last();
  await expect(day).toBeVisible();
  // Deux points visibles et libres de la colonne, près de son bord gauche, à
  // 60 px au moins l'un de l'autre. Les rendez-vous de la maquette dépendent
  // du jour du test (une réunion hebdomadaire tombait certains jours dans
  // cette colonne, sous le double-clic) : les points sont donc cherchés.
  const [y, y2] = await day.evaluate((el) => {
    let box = el.parentElement;
    while (box && box.scrollHeight <= box.clientHeight) box = box.parentElement;
    const view = (box ?? el).getBoundingClientRect();
    const r = el.getBoundingClientRect();
    const free: number[] = [];
    for (let at = Math.max(r.top, view.top) + 20; at < Math.min(r.bottom, view.bottom) - 10; at += 10) {
      const hit = document.elementFromPoint(r.left + 3, at);
      if (hit && el.contains(hit) && !hit.closest(".cal-event")) free.push(at - r.top);
    }
    const first = free[0] ?? 40;
    return [first, free.find((at) => at >= first + 60) ?? first + 60];
  });
  const dialog = page.getByRole("dialog");
  // Un clic choisit la case sans rien créer.
  await day.click({ position: { x: 3, y } });
  const picked = page.locator(".cal-selection.picked");
  await expect(picked).toHaveCount(1);
  await expect(dialog).toHaveCount(0);
  // Entrée ouvre le nouveau rendez-vous sur ce créneau.
  await page.keyboard.press("Enter");
  await expect(dialog).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(picked).toHaveCount(0);
  // Double-clic : même effet.
  await day.dblclick({ position: { x: 3, y: y2 } });
  await expect(dialog).toBeVisible();
});

test("IF3 : menu contextuel d'un contact, d'une pièce jointe et d'un rendez-vous", async ({ context, page }) => {
  const menu = page.getByRole("menu");
  // Pièce jointe : aperçu, application par défaut, téléchargement.
  const list = page.getByRole("listbox", { name: "Messages" });
  await list.getByText(/Réunion de lancement du projet de refonte/).click();
  await page.getByTitle("Aperçu de plan-de-salle.png").click({ button: "right" });
  await expect(menu.getByRole("menuitem", { name: "Ouvrir avec l'application par défaut" })).toBeVisible();
  await expect(menu.getByRole("menuitem", { name: "Enregistrer sous…" })).toBeVisible();
  const [preview] = await Promise.all([context.waitForEvent("page"), menu.getByRole("menuitem", { name: "Aperçu" }).click()]);
  await expect(preview.getByRole("img", { name: "Image jointe" })).toBeVisible();
  await preview.close();

  // Contact : au clavier (Maj+F10), puis Échap.
  await page.getByRole("button", { name: "Contacts" }).click();
  const row = page.locator(".contact-row").first();
  await row.focus();
  await page.keyboard.press("Shift+F10");
  await expect(menu.getByRole("menuitem").first()).toBeFocused();
  await expect(menu.getByRole("menuitem", { name: "Supprimer" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(row).toBeFocused();

  // Rendez-vous : « Modifier » ouvre directement l'éditeur.
  await page.getByRole("button", { name: "Agenda", exact: true }).click();
  await page.getByText("Conférence DevOps").first().click({ button: "right" });
  await expect(menu.getByRole("menuitem", { name: "Ouvrir" })).toBeVisible();
  await menu.getByRole("menuitem", { name: "Modifier" }).click();
  await expect(page.getByRole("dialog").getByRole("button", { name: "Enregistrer" })).toBeVisible();
});

test("W1 : envoi retenu par son délai, annulé, puis rouvert sans erreur", async ({ context, page }) => {
  await page.evaluate(() => localStorage.setItem("librix.mail", JSON.stringify({ undoSendSeconds: 5 })));
  await page.reload();
  const compose = await newMail(context, page);
  await write(compose, "marie.dupont@example.com", "À retenir", "Texte à garder");
  const closed = compose.waitForEvent("close");
  await send(compose);
  // Avis « Envoi dans … » avec « Annuler » dans la fenêtre principale.
  await expect(page.getByText(/Envoi dans \d s/).first()).toBeVisible();
  const [reopened] = await Promise.all([context.waitForEvent("page"), page.getByText("Annuler", { exact: true }).click()]);
  await closed;
  await expect(page.getByText("Envoi annulé", { exact: true })).toBeVisible();
  await expect(reopened.getByLabel("Objet")).toHaveValue("À retenir");
  await expect(reopened.getByLabel("Corps du message")).toContainText("Texte à garder");
  await expect(page.getByText("Message envoyé", { exact: true })).toHaveCount(0);
});

test("W1 : sans annulation, le message part à la fin du délai", async ({ context, page }) => {
  await page.evaluate(() => localStorage.setItem("librix.mail", JSON.stringify({ undoSendSeconds: 5 })));
  await page.reload();
  const compose = await newMail(context, page);
  await write(compose, "marie.dupont@example.com", "Parti", "Texte");
  await send(compose);
  await expect(page.getByText(/Envoi dans \d s/).first()).toBeVisible();
  await expect(page.getByText("Message envoyé", { exact: true })).toBeVisible({ timeout: 10_000 });
});

test("W2 : envoyer plus tard, puis modifier depuis « À envoyer »", async ({ context, page }) => {
  const compose = await newMail(context, page);
  await write(compose, "marie.dupont@example.com", "Pour demain", "Texte programmé");
  const closed = compose.waitForEvent("close");
  await compose.getByRole("button", { name: "Envoyer plus tard" }).click();
  await compose.getByRole("menuitem", { name: /Demain matin, 8 h/ }).click();
  await closed;
  await expect(page.getByText("Message programmé", { exact: true }).first()).toBeVisible();
  // « À envoyer » apparaît dans la colonne des dossiers, avec le message.
  await page.getByRole("treeitem", { name: /À envoyer/ }).click();
  const list = page.getByRole("region", { name: "À envoyer" });
  await expect(list.getByText("Pour demain")).toBeVisible();
  // Modifier : retiré du programme et rouvert dans la rédaction.
  const [reopened] = await Promise.all([context.waitForEvent("page"), list.getByRole("button", { name: "Modifier" }).click()]);
  await expect(reopened.getByLabel("Objet")).toHaveValue("Pour demain");
  await expect(reopened.getByLabel("Corps du message")).toContainText("Texte programmé");
  await expect(page.getByRole("treeitem", { name: /À envoyer/ })).toHaveCount(0);
});

test("W3 : modèles créés dans les Paramètres, insérés par la rédaction avec leur objet", async ({ context, page }) => {
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "Modèles", exact: true }).click();
  const editor = settings.getByRole("textbox", { name: "Texte du modèle" });
  await editor.click();
  await page.keyboard.type("Merci pour votre message, je reviens vers vous.");
  await settings.getByRole("button", { name: "Renommer ce modèle" }).click();
  await settings.getByLabel("Nom du modèle").fill("Accusé de réception");
  await page.keyboard.press("Enter");
  await settings.getByLabel("Objet").fill("Bien reçu");
  // Un second modèle, réservé à un autre compte : pas proposé ici.
  await settings.getByRole("button", { name: "Nouveau modèle" }).click();
  await expect(editor).toHaveText("");
  await editor.click();
  await page.keyboard.type("Texte d'un autre compte");
  await settings.getByLabel("Proposé pour").selectOption("pro");
  // Revenir au premier : texte et objet gardés.
  const list = settings.getByRole("listbox", { name: "Modèles" });
  await list.getByRole("option", { name: "Accusé de réception" }).click();
  await expect(editor).toHaveText("Merci pour votre message, je reviens vers vous.");
  await expect(settings.getByLabel("Objet")).toHaveValue("Bien reçu");
  await settings.getByRole("button", { name: "Enregistrer les modèles" }).click();
  await expect(settings.getByText("Enregistrés", { exact: true })).toBeVisible();
  await settings.getByRole("button", { name: "Fermer" }).click();

  const compose = await newMail(context, page);
  await compose.getByRole("button", { name: "Insérer un modèle" }).click();
  await expect(compose.getByRole("menuitem")).toHaveCount(1);
  await compose.getByRole("menuitem", { name: "Accusé de réception" }).click();
  await expect(compose.getByLabel("Corps du message")).toContainText("Merci pour votre message, je reviens vers vous.");
  await expect(compose.getByLabel("Objet")).toHaveValue("Bien reçu");
  // Un objet déjà écrit n'est pas remplacé.
  await compose.getByLabel("Objet").fill("Mon objet");
  await compose.getByRole("button", { name: "Insérer un modèle" }).click();
  await compose.getByRole("menuitem", { name: "Accusé de réception" }).click();
  await expect(compose.getByLabel("Objet")).toHaveValue("Mon objet");
});

test("U2 : conversation repliée avec sa réponse envoyée, dépliée, puis liste à plat", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  const row = list.getByRole("option").filter({ hasText: "Devis pour l'audit d'architecture" });
  await expect(row).toHaveCount(1);
  await expect(row.locator(".thread-count")).toHaveText("2");
  await row.getByRole("button", { name: "Déplier la conversation" }).click();
  const sent = list.getByRole("option").filter({ hasText: "RE: Devis pour l'audit d'architecture" });
  await expect(sent).toContainText("Envoyé");
  await list.getByRole("button", { name: "Replier la conversation" }).click();
  await expect(sent).toHaveCount(0);
  // Réglage général coupé : liste à plat.
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "Général" }).click();
  await settings.getByRole("switch", { name: "Regrouper les messages en conversations" }).click();
  await settings.getByRole("button", { name: "Fermer" }).click();
  await expect(list.locator(".thread-count")).toHaveCount(0);
});

test("U3 : la conversation dans le volet de lecture, un autre message ouvert à sa place", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await list.getByRole("option").filter({ hasText: "Devis pour l'audit d'architecture" }).click();
  const reading = page.getByRole("region", { name: "Volet de lecture" });
  const strip = reading.getByRole("navigation", { name: "Messages de la conversation" });
  await expect(strip.getByRole("button")).toHaveCount(2);
  await expect(reading.getByRole("heading", { level: 1 })).toHaveText("Devis pour l'audit d'architecture");
  // La réponse envoyée, ouverte depuis le volet ; la sélection de la liste ne change pas.
  // Visée par son texte : « Vous » figure aussi dans le message de Julien (« Vous trouverez… »).
  const reply = strip.getByRole("button").filter({ hasText: "Merci, je regarde" });
  await expect(reply).toContainText("Vous");
  await reply.click();
  await expect(reading.getByRole("heading", { level: 1 })).toHaveText("RE: Devis pour l'audit d'architecture");
  await expect(reply).toHaveAttribute("aria-current", "true");
  await expect(list.getByRole("option", { selected: true })).toHaveCount(1);
});

/** Ouvre l'assistant d'ajout de compte (lot I2) et cherche les réglages de l'adresse. */
async function wizard(page: Page, email: string) {
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "Ajouter un compte" }).click();
  await settings.getByLabel("Votre nom").fill("Camille Martin");
  await settings.getByLabel("Adresse e-mail").fill(email);
  await settings.getByRole("button", { name: "Continuer" }).click();
  return settings;
}

test("I2 : fournisseur trouvé, compte testé puis ajouté", async ({ page }) => {
  const settings = await wizard(page, "camille@exemple.fr");
  await expect(settings.getByText("Source : base des fournisseurs de Thunderbird (copie intégrée)")).toBeVisible();
  await expect(settings.getByText("imap.exemple.fr:993 (SSL/TLS)")).toBeVisible();
  await settings.getByLabel("Mot de passe").fill("secret");
  await settings.getByRole("button", { name: "Se connecter" }).click();
  await expect(page.getByText("Compte ajouté", { exact: true })).toBeVisible();
  // Retour à la liste, avec le nouveau compte.
  await expect(settings.getByRole("heading", { name: "Comptes de messagerie" })).toBeVisible();
  await expect(settings.getByText("camille@exemple.fr")).toBeVisible();
});

test("I2 : mot de passe refusé, l'erreur s'affiche et rien n'est ajouté", async ({ page }) => {
  const settings = await wizard(page, "camille@exemple.fr");
  await settings.getByLabel("Mot de passe").fill("faux");
  await settings.getByRole("button", { name: "Se connecter" }).click();
  await expect(settings.getByText("Identifiant ou mot de passe refusé (AUTHENTICATIONFAILED)").first()).toBeVisible();
  await expect(settings.getByRole("button", { name: "Se connecter" })).toBeEnabled();
  await expect(page.getByText("Compte ajouté", { exact: true })).toHaveCount(0);
});

test("I2 : serveurs hors du domaine signalés, domaine inconnu vers le formulaire complet", async ({ page }) => {
  const settings = await wizard(page, "camille@hebergeur.example");
  await expect(settings.getByText("Serveurs hors de votre domaine")).toBeVisible();
  await settings.getByLabel("Adresse e-mail").fill("camille@inconnu.example");
  await settings.getByRole("button", { name: "Continuer" }).click();
  await expect(settings.getByText("Réglages introuvables")).toBeVisible();
  await settings.getByRole("button", { name: "Modifier à la main" }).click();
  await expect(settings.getByRole("heading", { name: "Ajouter un compte IMAP" })).toBeVisible();
  // Adresse, nom et identifiant repris de l'assistant.
  await expect(settings.getByLabel("Adresse e-mail")).toHaveValue("camille@inconnu.example");
  await expect(settings.getByLabel("Votre nom")).toHaveValue("Camille Martin");
});

test("I3 : Proton Mail par Bridge, certificat confirmé avant le mot de passe", async ({ page }) => {
  const settings = await wizard(page, "camille@proton.me");
  await expect(settings.getByText("Proton Mail passe par Proton Mail Bridge")).toBeVisible();
  await expect(settings.getByRole("button", { name: "Se connecter" })).toBeDisabled();
  await settings.getByRole("button", { name: "Lire le certificat de Bridge" }).click();
  await expect(settings.getByText(/^([0-9A-F]{2}:){31}[0-9A-F]{2}$/)).toBeVisible();
  // Le mot de passe de Bridge n'est demandé qu'une fois le certificat accepté.
  await expect(settings.getByLabel("Mot de passe de Bridge")).toHaveCount(0);
  await settings.getByRole("checkbox").check();
  await settings.getByLabel("Mot de passe de Bridge").fill("secret");
  await settings.getByRole("button", { name: "Se connecter" }).click();
  await expect(page.getByText("Compte ajouté", { exact: true })).toBeVisible();
  // Le compte enregistré garde l'empreinte, montrée dans son formulaire.
  await settings.getByRole("button", { name: "Actions pour Proton Mail" }).click();
  await page.getByRole("menuitem", { name: "Modifier" }).click();
  await expect(settings.getByRole("group", { name: "Proton Mail Bridge" })).toBeVisible();
  await expect(settings.getByText(/^([0-9A-F]{2}:){31}[0-9A-F]{2}$/)).toBeVisible();
});

test("Gmail : mot de passe d'application dans l'assistant, application Google par le formulaire complet", async ({ page }) => {
  const settings = await wizard(page, "camille@gmail.com");
  await expect(settings.getByLabel("Mot de passe d'application")).toBeVisible();
  await settings.getByLabel("Mot de passe d'application").fill("secret");
  await expect(settings.getByRole("button", { name: "Se connecter", exact: true })).toBeEnabled();
  await settings.getByRole("button", { name: "Se connecter avec Google" }).click();
  await expect(settings.getByRole("heading", { name: "Ajouter un compte IMAP" })).toBeVisible();
  await expect(settings.getByLabel("Adresse e-mail")).toHaveValue("camille@gmail.com");
});

test("MS2 : Outlook.com, l'ID d'application proposé se voit, se remplace ou s'oublie", async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem("librix.demo.oauth", "lastUsed"));
  await page.reload();
  const settings = await wizard(page, "camille@outlook.fr");
  await settings.getByRole("button", { name: "Continuer" }).click();
  await expect(settings.getByRole("heading", { name: "Ajouter un compte IMAP" })).toBeVisible();
  // Le dernier ID utilisé est proposé, abrégé : pas de champ à remplir.
  await expect(settings.getByText("ID d'application proposé (le dernier utilisé) : 1a2b3c4d…abcd")).toBeVisible();
  await expect(settings.getByLabel("ID d'application (client)")).toHaveCount(0);
  await expect(settings.getByRole("button", { name: "Se connecter à Outlook.com" })).toBeEnabled();
  // Remplacer : le champ revient, la connexion attend un ID complet.
  await settings.getByRole("button", { name: "Remplacer" }).click();
  await expect(settings.getByLabel("ID d'application (client)")).toBeVisible();
  await expect(settings.getByRole("button", { name: "Se connecter à Outlook.com" })).toBeDisabled();
  await settings.getByRole("button", { name: "Annuler" }).first().click();
  await expect(settings.getByLabel("ID d'application (client)")).toHaveCount(0);
  // Oublier : plus rien de proposé, le champ est demandé.
  await settings.getByRole("button", { name: "Oublier" }).click();
  await expect(page.getByText("ID d'application oublié", { exact: true })).toBeVisible();
  await expect(settings.getByLabel("ID d'application (client)")).toBeVisible();
  await expect(settings.getByText(/ID d'application proposé/)).toHaveCount(0);
});

test("MS2 : compte Outlook.com connecté, son ID se remplace mais ne s'oublie pas", async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem("librix.demo.oauth", "account"));
  await page.reload();
  const settings = await wizard(page, "camille@outlook.fr");
  await settings.getByRole("button", { name: "Continuer" }).click();
  await expect(settings.getByText("ID d'application de ce compte : 1a2b3c4d…abcd")).toBeVisible();
  await expect(settings.getByRole("button", { name: "Remplacer" })).toBeVisible();
  await expect(settings.getByRole("button", { name: "Oublier" })).toHaveCount(0);
});

// Suppression d'une sélection de plusieurs messages (signalé par un testeur le
// 17 novembre 2026) : touche Suppr, bouton de la barre et clic droit › Supprimer
// doivent tous envoyer toute la sélection, de deux comptes différents, aux
// éléments supprimés.
const twoAccounts = ["Repas de dimanche", "Pièces manquantes pour la clôture"];

async function selectTwo(page: Page) {
  const list = page.getByRole("listbox", { name: "Messages" });
  await list.getByText(twoAccounts[0]).click();
  await list.getByText(twoAccounts[1]).click({ modifiers: ["Control"] });
  await expect(list.locator(".msg.selected")).toHaveCount(2);
  return list;
}

async function bothGone(page: Page) {
  const list = page.getByRole("listbox", { name: "Messages" });
  for (const subject of twoAccounts) await expect(list.getByText(subject)).toHaveCount(0);
  await expect(page.getByText("Votre relevé d'octobre est disponible")).toBeVisible();
}

test("sélection supprimée par la touche Suppr", async ({ page }) => {
  await selectTwo(page);
  await page.keyboard.press("Delete");
  await bothGone(page);
});

test("R2 : après Suppr, le message suivant est sélectionné et les flèches continuent", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await expect(list.locator(".msg").nth(3)).toBeVisible();
  const subjects = await list.locator(".msg .msg-subject").allInnerTexts();
  await list.locator(".msg").first().click();
  await page.keyboard.press("Delete");
  await expect(list.getByText(subjects[0], { exact: true })).toHaveCount(0);
  await expect(list.locator(".msg.selected .msg-subject")).toHaveText(subjects[1]);
  await page.keyboard.press("ArrowDown");
  await expect(list.locator(".msg.selected .msg-subject")).toHaveText(subjects[2]);
  // Sans confirmation : aucune fenêtre ouverte.
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("sélection supprimée par le bouton de la barre", async ({ page }) => {
  await selectTwo(page);
  await page.getByRole("toolbar", { name: "Actions sur la sélection" }).getByRole("button", { name: "Supprimer" }).click();
  await bothGone(page);
});

test("sélection supprimée par clic droit › Supprimer", async ({ page }) => {
  const list = await selectTwo(page);
  await list.getByText(twoAccounts[0]).click({ button: "right" });
  await page.getByRole("menuitem", { name: "Supprimer" }).click();
  await bothGone(page);
});

test("Restaurer : un message supprimé revient dans son dossier d'origine", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await list.getByText("Repas de dimanche").click();
  await page.keyboard.press("Delete");
  await expect(list.getByText("Repas de dimanche")).toHaveCount(0);
  await page.getByRole("treeitem").filter({ hasText: "Éléments supprimés" }).first().click();
  await list.getByText("Repas de dimanche").click();
  await page.getByRole("toolbar", { name: "Actions sur la sélection" }).getByRole("button", { name: "Restaurer" }).click();
  await expect(page.locator(".fui-ToastTitle").getByText("1 élément restauré", { exact: true })).toBeVisible();
  await expect(list.getByText("Repas de dimanche")).toHaveCount(0);
  await page.getByRole("treeitem").filter({ hasText: "Boîte de réception" }).first().click();
  await expect(list.getByText("Repas de dimanche")).toBeVisible();
});

test("SP1 : signaler comme indésirable, Annuler, puis au clavier et retour par le clic droit", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  const bar = page.getByRole("toolbar", { name: "Actions sur la sélection" });
  const toast = page.locator(".fui-ToastTitle");
  await list.getByText("Repas de dimanche").click();
  await bar.getByRole("button", { name: "Indésirable", exact: true }).click();
  await expect(toast.getByText("Message signalé comme indésirable", { exact: true })).toBeVisible();
  await expect(list.getByText("Repas de dimanche")).toHaveCount(0);
  // Dossier des indésirables créé au premier signalement.
  const junkFolder = page.getByRole("treeitem").filter({ hasText: /Courrier indésirable|Junk/ }).first();
  await expect(junkFolder).toBeVisible();
  // Annuler : rendu à la boîte de réception.
  await page.locator(".fui-Toast").getByRole("button", { name: "Annuler" }).click();
  await expect(list.getByText("Repas de dimanche")).toBeVisible();
  // Maj+J : de nouveau signalé.
  await list.getByText("Repas de dimanche").click();
  await page.keyboard.press("Shift+J");
  await expect(list.getByText("Repas de dimanche")).toHaveCount(0);
  // Dans les indésirables : « Ce n'est pas un indésirable » le rend à la boîte de réception.
  await junkFolder.click();
  await list.getByText("Repas de dimanche").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Ce n'est pas un indésirable" }).click();
  await expect(toast.getByText("Message signalé comme légitime", { exact: true })).toBeVisible();
  await expect(list.getByText("Repas de dimanche")).toHaveCount(0);
  await page.getByRole("treeitem").filter({ hasText: "Boîte de réception" }).first().click();
  await expect(list.getByText("Repas de dimanche")).toBeVisible();
});

test("SP2 : Paramètres › Courrier, ce que le filtre a appris, et l'oublier", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await list.getByText("Repas de dimanche").click();
  await page.keyboard.press("Shift+J");
  await expect(list.getByText("Repas de dimanche")).toHaveCount(0);
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "Courrier", exact: true }).click();
  await expect(settings.getByText(/Appris de vos signalements : 1 indésirables et 0 messages légitimes/)).toBeVisible();
  await expect(settings.getByRole("checkbox", { name: "Trier automatiquement les nouveaux messages indésirables" })).toBeChecked();
  await settings.getByRole("button", { name: "Oublier l'apprentissage" }).click();
  await settings.getByRole("button", { name: "Oublier", exact: true }).click();
  await expect(settings.getByText(/Appris de vos signalements : 0 indésirables et 0 messages légitimes/)).toBeVisible();
});

test("menu de sélection : non lus, aucun, tous", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await expect(list.locator(".msg").first()).toBeVisible();
  const unread = await list.locator(".msg.unread").count();
  expect(unread).toBeGreaterThan(1);
  await page.getByRole("checkbox", { name: "Sélectionner", exact: true }).click();
  await page.getByRole("menuitem", { name: "Non lus", exact: true }).click();
  await expect(list.locator(".msg.selected")).toHaveCount(unread);
  await expect(list.locator(".msg.selected:not(.unread)")).toHaveCount(0);
  await page.getByRole("checkbox", { name: "Sélectionner", exact: true }).click();
  await page.getByRole("menuitem", { name: "Aucun", exact: true }).click();
  await expect(list.locator(".msg.selected")).toHaveCount(0);
  await page.getByRole("checkbox", { name: "Sélectionner", exact: true }).click();
  await page.getByRole("menuitem", { name: "Tous", exact: true }).click();
  await expect(list.locator(".msg.selected")).toHaveCount(await list.locator(".msg").count());
});

test("clic droit › Marquer comme lu sur toute la sélection", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await expect(list.locator(".msg").first()).toBeVisible();
  await page.getByRole("checkbox", { name: "Sélectionner", exact: true }).click();
  await page.getByRole("menuitem", { name: "Non lus", exact: true }).click();
  await list.locator(".msg.selected").first().click({ button: "right" });
  await page.getByRole("menuitem", { name: "Marquer comme lu" }).click();
  await expect(list.locator(".msg.unread")).toHaveCount(0);
});

test("IF4 : à la taille minimale, rien ne déborde ni ne passe à la ligne", async ({ page }) => {
  await page.setViewportSize({ width: 1000, height: 600 });
  const noOverflow = () =>
    page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);
  await expect(page.getByRole("listbox", { name: "Messages" })).toBeVisible();
  expect(await noOverflow()).toBe(true);
  // Agenda : la barre tient sur une ligne, le titre est abrégé.
  await page.getByRole("button", { name: "Agenda", exact: true }).click();
  const toolbar = page.locator(".cal-toolbar");
  await expect(toolbar).toBeVisible();
  expect((await toolbar.boundingBox())?.height ?? 99).toBeLessThan(64);
  await expect(page.locator(".cal-title-short")).toBeVisible();
  await expect(page.locator(".cal-title-long")).toBeHidden();
  const fits = await page
    .locator(".cal-title")
    .evaluate((el) => el.scrollWidth <= el.clientWidth);
  expect(fits).toBe(true);
  expect(await noOverflow()).toBe(true);
  // Contacts : « Nouveau groupe » et l'import/export sur la même ligne.
  await page.getByRole("button", { name: "Contacts", exact: true }).click();
  const group = await page.getByRole("button", { name: "Nouveau groupe" }).boundingBox();
  const transfer = await page.locator(".pim-transfer").boundingBox();
  expect(Math.abs((group?.y ?? 0) - (transfer?.y ?? 99))).toBeLessThan(8);
  expect(await noOverflow()).toBe(true);
});

test("IF8 : barre de commandes du message, aucun libellé coupé quand la police est plus large", async ({ page }) => {
  for (const size of [
    { width: 1440, height: 900 },
    { width: 1000, height: 600 },
  ]) {
    // Fenêtre ouverte à cette taille : le défaut ne se voyait que dans une barre construite d'emblée à sa largeur.
    await page.setViewportSize(size);
    await page.reload();
    // Lettres écartées : le texte des boutons s'élargit comme avec une police plus large que celle des tests.
    await page.addStyleTag({ content: ".actionbar .action-btn { letter-spacing: 0.08em; }" });
    await page.locator(".msg-subject", { hasText: "Repas de dimanche" }).click();
    await expect(page.locator(".actionbar .action-btn").first()).toBeVisible();
    // La barre range dans « Plus » ce qui ne tient pas : on lui laisse le temps de se recalculer.
    await page.waitForTimeout(500);
    const clipped = await page.locator(".actionbar .action-btn").evaluateAll((buttons) =>
      buttons
        .filter((b) => b.getBoundingClientRect().width > 0 && b.scrollWidth > b.clientWidth + 1)
        .map((b) => b.textContent?.trim() ?? ""),
    );
    expect(clipped, `largeur ${size.width}`).toEqual([]);
  }
});

test("IF5 : compte, indicateur et agenda dits autrement que par la couleur", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await expect(list.locator(".msg").first()).toBeVisible();
  // Pastille du compte : nommée pour les lecteurs d'écran.
  await expect(list.locator(".msg-account-dot").first()).toHaveAttribute("aria-label", /\S/);
  // Bouton d'indicateur d'une ligne : son état est dit, pas seulement coloré.
  await expect(list.locator('.msg-actions button[aria-pressed="true"]').first()).toBeAttached();
  // Rendez-vous : l'infobulle nomme l'agenda, que la couleur seule désignait.
  await page.getByRole("button", { name: "Agenda", exact: true }).click();
  await expect(page.locator(".cal-event").first()).toHaveAttribute("title", / · \S/);
});

test("IF2d : liens du message au clavier, adresse du lien affichée", async ({ page }) => {
  await page.getByText("Votre relevé d'octobre est disponible").click();
  const link = page.frameLocator("iframe.reading-body").getByText("www.banque.example.com");
  await expect(link).toBeVisible();
  const hint = page.locator(".link-hint");
  await expect(hint).toHaveText("");
  // L depuis la liste : le premier lien du message reçoit le focus, son adresse réelle est affichée.
  await page.keyboard.press("l");
  await expect(link).toBeFocused();
  await expect(hint).toHaveText("https://banque-exemple.example.net/connexion");
  // F6 dans le message : on en sort, l'adresse s'efface.
  await page.keyboard.press("F6");
  await expect(link).not.toBeFocused();
  await expect(hint).toHaveText("");
  // Maj+L : le dernier lien.
  await page.keyboard.press("Shift+L");
  await expect(hint).not.toHaveText("");
});

test("IF7 : aide par F1 dans le courrier, l'agenda, les contacts et la rédaction", async ({ context, page }) => {
  const help = page.getByRole("dialog", { name: "Raccourcis clavier" });
  const closeHelp = async () => {
    await page.keyboard.press("Escape");
    await expect(help).toHaveCount(0);
  };
  // Courrier, depuis le champ de recherche, où « ? » serait du texte.
  await expect(page.getByRole("listbox", { name: "Messages" })).toBeVisible();
  await page.keyboard.press("/");
  await expect(page.locator(".list-search input")).toBeFocused();
  await page.keyboard.press("F1");
  await expect(help).toContainText("Ouvrir la palette de commandes");
  await expect(help).toContainText("? ou F1");
  await closeHelp();
  // Depuis le corps du message : F1 et Ctrl+K sont rendues à la fenêtre.
  await page.getByText("Repas de dimanche").click();
  const body = page.frameLocator("iframe.reading-body").locator("body");
  await expect(body).toContainText("On se retrouve à 12 h 30 dimanche ?");
  await body.click();
  await page.keyboard.press("F1");
  await expect(help).toBeVisible();
  await closeHelp();
  await body.click();
  await page.keyboard.press("Control+k");
  await expect(page.getByRole("dialog", { name: "Palette de commandes" })).toBeVisible();
  await page.keyboard.press("Escape");
  // Agenda : F1 ; contacts : « ? ».
  await page.getByRole("button", { name: "Agenda", exact: true }).click();
  await expect(page.locator(".calendar-view")).toBeVisible();
  await page.keyboard.press("F1");
  await expect(help).toBeVisible();
  await closeHelp();
  await page.getByRole("button", { name: "Contacts", exact: true }).click();
  await expect(page.locator(".contacts-list")).toBeVisible();
  await page.keyboard.press("?");
  await expect(help).toBeVisible();
  await closeHelp();
  // Rédaction : F1 depuis un champ ; l'aide ne montre que les raccourcis de cette fenêtre.
  await page.getByRole("button", { name: "Courrier", exact: true }).click();
  const compose = await newMail(context, page);
  await compose.getByLabel("Objet").click();
  await compose.keyboard.press("F1");
  const composeHelp = compose.getByRole("dialog", { name: "Raccourcis clavier" });
  await expect(composeHelp).toContainText("Enregistrer le brouillon");
  await expect(composeHelp).toContainText("Ctrl+Entrée");
  await expect(composeHelp).not.toContainText("Archiver");
  await compose.keyboard.press("Escape");
  await expect(composeHelp).toHaveCount(0);
  await compose.close();
});

test("IF7 : « Aucun lien dans ce message » s'efface seul", async ({ page }) => {
  await page.getByText("Repas de dimanche").click();
  await expect(page.frameLocator("iframe.reading-body").locator("body")).toContainText("On se retrouve à 12 h 30 dimanche ?");
  const hint = page.locator(".link-hint");
  await page.keyboard.press("l");
  await expect(hint).toHaveText("Aucun lien dans ce message");
  await expect(hint).toHaveText("", { timeout: 10_000 });
});

test("IF2 : nouveau rendez-vous, le focus va au titre et non au bouton de fermeture", async ({ page }) => {
  await page.getByRole("button", { name: "Agenda", exact: true }).click();
  await page.locator(".cal-new").click();
  const dialog = page.getByRole("dialog", { name: "Nouveau rendez-vous" });
  await expect(dialog.getByLabel("Titre")).toBeFocused();
});

// Le navigateur de test se présente par défaut comme un Chrome sous Windows :
// l'ordre des boutons de Linux se vérifie avec un agent utilisateur de Linux.
test.describe("sous Linux", () => {
  test.use({ userAgent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15" });

  test("IF2 : confirmation, bouton sans danger en premier et sous le focus", async ({ page }) => {
    await page.getByRole("treeitem").filter({ hasText: "Factures" }).click({ button: "right" });
    await page.getByRole("menuitem", { name: "Supprimer le dossier" }).click();
    const dialog = page.getByRole("dialog", { name: "Supprimer le dossier" });
    await expect(dialog.getByRole("button").first()).toHaveText("Annuler");
    await expect(dialog.getByRole("button", { name: "Annuler" })).toBeFocused();
  });
});

test.describe("sous Windows", () => {
  test.use({ userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36 Edg/130.0.0.0" });

  test("IF2 : confirmation, l'action en premier mais le focus sur le bouton sans danger", async ({ page }) => {
    await page.getByRole("treeitem").filter({ hasText: "Factures" }).click({ button: "right" });
    await page.getByRole("menuitem", { name: "Supprimer le dossier" }).click();
    const dialog = page.getByRole("dialog", { name: "Supprimer le dossier" });
    await expect(dialog.getByRole("button").first()).toHaveText("Supprimer");
    await expect(dialog.getByRole("button", { name: "Annuler" })).toBeFocused();
    // Entrée ne supprime donc rien : elle ferme le dialogue.
    await page.keyboard.press("Enter");
    await expect(dialog).toHaveCount(0);
    await expect(page.getByRole("treeitem").filter({ hasText: "Factures" })).toBeVisible();
  });
});

test("IF6 : compte incomplet, le bouton de validation dit ce qui manque", async ({ page }) => {
  const settings = await wizard(page, "camille@inconnu.example");
  await settings.getByRole("button", { name: "Modifier à la main" }).click();
  const add = settings.getByRole("button", { name: "Ajouter le compte" });
  // Serveurs et mot de passe manquants : nommés par le bouton, inactif mais atteignable.
  await expect(add).toHaveAttribute("aria-disabled", "true");
  await expect(add).toHaveAttribute("title", /^À remplir : .*Mot de passe.*Serveur/);
  // Par leur rôle : le libellé d'un champ obligatoire porte un astérisque, pas son nom accessible.
  await settings.getByRole("textbox", { name: "Mot de passe", exact: true }).fill("secret-de-test");
  await settings.getByRole("textbox", { name: "Serveur", exact: true }).first().fill("imap.inconnu.example");
  await settings.getByRole("textbox", { name: "Serveur", exact: true }).last().fill("smtp.inconnu.example");
  await expect(add).not.toHaveAttribute("aria-disabled", "true");
});

test("IF6 : contact sans nom ni adresse, le bouton « Enregistrer » le dit", async ({ page }) => {
  await page.getByRole("button", { name: "Contacts", exact: true }).click();
  await page.getByRole("button", { name: "Nouveau contact" }).click();
  const save = page.getByRole("button", { name: "Enregistrer", exact: true });
  await expect(save).toHaveAttribute("title", "Indiquez au moins un nom ou une adresse.");
  await page.getByLabel("Prénom").fill("Camille");
  await expect(save).not.toHaveAttribute("aria-disabled", "true");
});

test("IF6b : signature modifiée, quitter la rubrique ou fermer demande quoi en faire", async ({ page }) => {
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "Courrier" }).click();
  const editor = settings.getByRole("textbox", { name: "Signature mise en forme (messages en HTML)" });
  await editor.click();
  await page.keyboard.type("Signature en cours");
  const ask = page.getByRole("dialog", { name: "Modifications non enregistrées" });
  // Autre rubrique : question posée, focus sur le bouton sans danger ; « Annuler » reste sur place.
  await settings.getByRole("button", { name: "Général" }).click();
  await expect(ask).toContainText("Les signatures ont été modifiées.");
  await expect(ask.getByRole("button", { name: "Annuler" })).toBeFocused();
  await ask.getByRole("button", { name: "Annuler" }).click();
  await expect(editor).toContainText("Signature en cours");
  // Fermeture des paramètres : même question ; « Enregistrer » enregistre puis ferme.
  await settings.getByRole("button", { name: "Fermer" }).click();
  await ask.getByRole("button", { name: "Enregistrer" }).click();
  await expect(settings).toHaveCount(0);
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  await settings.getByRole("button", { name: "Courrier" }).click();
  await expect(editor).toContainText("Signature en cours");
  // « Abandonner » : la modification suivante est perdue, à la demande.
  await editor.click();
  await page.keyboard.type(" à jeter");
  await settings.getByRole("button", { name: "Général" }).click();
  await ask.getByRole("button", { name: "Abandonner" }).click();
  await expect(ask).toHaveCount(0);
  await settings.getByRole("button", { name: "Courrier" }).click();
  await expect(editor).toContainText("Signature en cours");
  await expect(editor).not.toContainText("à jeter");
  // Sans modification, on change de rubrique sans question.
  await settings.getByRole("button", { name: "Général" }).click();
  await expect(ask).toHaveCount(0);
});

test("IF6b : rappel d'un rendez-vous appliqué dès qu'il est choisi, la fiche reste ouverte", async ({ page }) => {
  await page.getByRole("button", { name: "Agenda", exact: true }).click();
  await page.locator(".cal-event").filter({ hasText: "Réunion d'équipe" }).first().click();
  const sheet = page.getByRole("dialog");
  const reminder = sheet.getByLabel("Rappel");
  await reminder.selectOption({ index: 2 });
  // L'avis est aussi dans la zone lue par les lecteurs d'écran : on vise son titre affiché.
  await expect(page.locator(".fui-ToastTitle").filter({ hasText: "Rappel enregistré" })).toBeVisible();
  await expect(sheet.getByRole("button", { name: "Enregistrer le rappel" })).toHaveCount(0);
  await expect(reminder).toBeVisible();
});

test("EM1 : émoticône cherchée par son nom, insérée au curseur du corps", async ({ context, page }) => {
  const compose = await newMail(context, page);
  const body = compose.getByLabel("Corps du message");
  await body.click();
  await compose.keyboard.type("Merci ");
  await compose.getByRole("button", { name: "Insérer une émoticône" }).click();
  const search = compose.getByLabel("Rechercher une émoticône");
  await expect(search).toBeFocused();
  // Nom français, sans accent ; le nom anglais trouve aussi.
  await search.fill("pouce vers le haut");
  await expect(compose.getByRole("button", { name: "pouce vers le haut", exact: true })).toBeVisible();
  await search.fill("thumbs up");
  await compose.getByRole("button", { name: "pouce vers le haut", exact: true }).click();
  await expect(body).toHaveText("Merci 👍");
  await expect(search).toHaveCount(0);
  await expect(body).toBeFocused();
  // Puis dans les récentes, à la réouverture.
  await compose.getByRole("button", { name: "Insérer une émoticône" }).click();
  await expect(compose.getByRole("tab", { name: "Récentes" })).toHaveAttribute("aria-selected", "true");
  await expect(compose.getByRole("group", { name: "Récentes" }).getByRole("button", { name: "pouce vers le haut" })).toBeVisible();
});

test("EM1 : au clavier, couleur de peau, et insertion dans l'objet", async ({ context, page }) => {
  const compose = await newMail(context, page);
  const subject = compose.getByLabel("Objet");
  await subject.fill("Bonjour");
  await subject.press("End");
  await compose.keyboard.press("Control+Shift+E");
  const search = compose.getByLabel("Rechercher une émoticône");
  await expect(search).toBeFocused();
  // Couleur de peau choisie : gardée pour les émoticônes qui l'acceptent.
  await compose.getByRole("radio", { name: "Peau claire" }).click();
  await search.fill("signe de la main");
  await search.press("ArrowDown");
  await expect(compose.getByRole("button", { name: "signe de la main", exact: true })).toBeFocused();
  await compose.keyboard.press("Enter");
  await expect(subject).toHaveValue("Bonjour👋🏻");
  await expect(subject).toBeFocused();
  // Échap ferme sans rien insérer.
  await compose.keyboard.press("Control+Shift+E");
  await expect(search).toBeVisible();
  await compose.keyboard.press("Escape");
  await expect(search).toHaveCount(0);
  await expect(subject).toHaveValue("Bonjour👋🏻");
});

test("EM2 : :) tapé dans le corps devient 🙂, Retour arrière rend le texte, l'objet n'est pas touché", async ({ context, page }) => {
  const compose = await newMail(context, page);
  await compose.getByLabel("Objet").fill("Bravo :) ");
  const body = compose.getByLabel("Corps du message");
  await body.click();
  await compose.keyboard.type("Merci :) et a bientot ;)!");
  await expect(body).toHaveText("Merci 🙂 et a bientot 😉!");
  // Retour arrière juste après la conversion : le texte tapé revient.
  await compose.keyboard.type(" <3 ");
  await expect(body).toHaveText("Merci 🙂 et a bientot 😉! ❤️ ");
  await compose.keyboard.press("Backspace");
  await expect(body).toHaveText("Merci 🙂 et a bientot 😉! <3 ");
  // Au milieu d'un mot ou d'une heure : rien.
  await compose.keyboard.type("rdv 12:30 a:) ");
  await expect(body).toContainText("rdv 12:30 a:) ");
  await expect(compose.getByLabel("Objet")).toHaveValue("Bravo :) ");
});

test("DT : tous les destinataires et la copie, repliés au-delà de trois puis dépliés", async ({ page }) => {
  await page.getByRole("listbox", { name: "Messages" }).getByText("Point d'avancement – migration CI/CD").click();
  const recipients = page.getByRole("region", { name: "Volet de lecture" }).locator(".reading-recipients");
  // Nom affiché, adresse au survol.
  await expect(recipients.getByTitle("s.bernard@client-a.example.com")).toContainText("Sophie Bernard");
  await expect(recipients.getByTitle("t.leroy@client-a.example.com")).toContainText("Thomas Leroy");
  const more = recipients.getByRole("button", { name: "et 2 autres" });
  await expect(more).toHaveAttribute("aria-expanded", "false");
  await expect(recipients.getByTitle("claire.martin@client-b.example.com")).toHaveCount(0);
  await more.click();
  await expect(recipients.getByText(/^Cc :/)).toBeVisible();
  await expect(recipients.getByTitle("claire.martin@client-b.example.com")).toContainText("Claire Martin");
  await expect(recipients.getByTitle("p.dupont@client-a.example.com")).toContainText("Dupont, Paul");
  await recipients.getByRole("button", { name: "Moins de destinataires" }).click();
  await expect(recipients.getByTitle("claire.martin@client-b.example.com")).toHaveCount(0);
});

test("CE : pas de compteur sur les éléments supprimés, même après une suppression", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Messages" });
  await list.getByText("Repas de dimanche").click();
  await page.keyboard.press("Delete");
  await expect(list.getByText("Repas de dimanche")).toHaveCount(0);
  const trash = page.getByRole("treeitem").filter({ hasText: "Éléments supprimés" });
  await expect(trash.first()).toBeVisible();
  await expect(trash.locator(".folder-count")).toHaveCount(0);
  // Message supprimé non lu : pas mis en avant non plus.
  await expect(trash.and(page.locator(".has-unread"))).toHaveCount(0);
});

test("IM : « Toujours pour cet expéditeur », images affichées, puis retiré dans Paramètres › Sécurité", async ({ page }) => {
  await page.getByRole("listbox", { name: "Messages" }).getByText("Votre commande a été expédiée").click();
  const banner = page.locator(".images-banner");
  await expect(banner).toContainText("les images distantes de ce message ne sont pas affichées");
  await banner.getByRole("button", { name: "Toujours pour cet expéditeur" }).click();
  await expect(banner).toHaveCount(0);
  await page.getByRole("button", { name: "Comptes et paramètres" }).click();
  const settings = page.getByRole("dialog", { name: "Paramètres" });
  await settings.getByRole("button", { name: "Sécurité", exact: true }).click();
  const list = settings.getByRole("list", { name: "Images distantes toujours affichées" });
  await expect(list.getByText("commandes@livres.example.com")).toBeVisible();
  await list.getByRole("button", { name: "Retirer commandes@livres.example.com" }).click();
  await expect(settings.getByText(/Aucun expéditeur pour l'instant/)).toBeVisible();
});
