import { api } from "./api";
import { t } from "./i18n";
import type { AttachmentInfo, Message } from "./types";

/** Avis de la fenêtre ; `closable` : bouton « Fermer » pour le retirer sans attendre. */
export type Notify = (title: string, body?: string, intent?: "success" | "error" | "info", options?: { closable?: boolean }) => void;

/**
 * « Enregistrer sous… » des pièces jointes `list` du message `m` (fenêtre
 * principale et fenêtre d'un message) : un avis par pièce non enregistrée,
 * puis un avis, qu'on peut fermer, pour celles qui l'ont été. Rien si la
 * boîte de dialogue a été fermée sans choix.
 */
export async function saveAttachments(notify: Notify, m: Message, list: AttachmentInfo[]): Promise<void> {
  if (list.length === 0) return;
  let result;
  try {
    result = await api.saveAttachments(
      m.id,
      list.map((a) => a.index),
    );
  } catch (e) {
    notify(list.length === 1 ? t("Échec : {name}", { name: list[0].name }) : t("Erreur"), String(e), "error");
    return;
  }
  if (!result) return;
  for (const f of result.failed) {
    const name = list.find((a) => a.index === f.index)?.name ?? "";
    notify(t("Échec : {name}", { name }), f.error, "error");
  }
  const saved = result.saved;
  if (saved.length === 1) notify(t("Pièce jointe enregistrée"), saved[0], "success", { closable: true });
  else if (saved.length > 1) {
    // Dossier du premier fichier, séparateur « / » ou « \ » (relecture complète n° 49).
    const dir = saved[0].slice(0, Math.max(saved[0].lastIndexOf("/"), saved[0].lastIndexOf("\\")));
    notify(t("{n} pièces jointes enregistrées", { n: saved.length }), dir, "success", { closable: true });
  }
}
