/** Etiquetas del detector (COCO, en inglés) en español, para mostrar. */
export const labelEs: Record<string, string> = {
  person: "Persona",
  car: "Auto",
  motorcycle: "Moto",
  bicycle: "Bicicleta",
  dog: "Perro",
  cat: "Gato",
  backpack: "Mochila",
  handbag: "Bolso",
};

export const labelOf = (label: string) => labelEs[label] ?? label;

/** Identificador interno a partir de un nombre: "Púlpito 2" → "pulpito_2". */
export const slugify = (s: string) =>
  s
    .toLowerCase()
    .normalize("NFD")
    .replace(/[̀-ͯ]/g, "")
    .replace(/[^a-z0-9]+/g, "_")
    .replace(/^_|_$/g, "")
    .slice(0, 32);

/** Un identificador que no esté en `taken` (le agrega _2, _3…). */
export function uniqueSlug(base: string, taken: Iterable<string>): string {
  const used = new Set(taken);
  const root = base || "camara";
  if (!used.has(root)) return root;
  for (let i = 2; ; i++) {
    const s = `${root}_${i}`;
    if (!used.has(s)) return s;
  }
}
