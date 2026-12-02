/** @param {unknown} raw @param {{ min: number, max: number, type: string }} field */
function parseClamped(raw, { min, max, type }) {
  const n = typeof raw === "number" || (typeof raw === "string" && raw.trim()) ? Number(raw) : NaN;
  if (!Number.isFinite(n)) return undefined;
  const clamped = Math.min(max, Math.max(min, n));
  return type === "int" ? Math.round(clamped) : Math.round(clamped * 10) / 10;
}

export default {
  mod: "hj-review",
  title: "Review",
  icon: "mods/hj-review/review.svg",
  envVars: ["HERDR_MOD_HJ_REVIEW_DIR"],
  file: "config.json",
  fields: [
    { key: "codeFontSize", type: "int", default: 13, min: 9, max: 24, step: 1, label: "Code font size",
      description: "Font size in the diff viewer.", parse: parseClamped },
    { key: "codeLineHeight", type: "number", default: 1.8, min: 1.2, max: 2.4, step: 0.1, label: "Line height",
      description: "Height of each code row as a multiple of the font size.", parse: parseClamped },
    { key: "codeFontFamily", type: "text", nullable: true, default: null, label: "Code font",
      placeholder: "App font",
      description: "Font family for the diff viewer. Leave blank to use the app font." },
  ],
};
