export default {
  mod: "hj-menu",
  title: "Menu",
  icon: "mods/workspace-chrome/square-pen.svg",
  envVars: ["HERDR_MOD_HJ_MENU_DIR"],
  file: "editors.json",
  fields: [
    {
      key: "editors", type: "custom", label: "Open With editors",
      description: "macOS applications listed in the Open With submenu.",
      default: [
        { label: "Zed", bundle: "dev.zed.Zed-Preview" },
        { label: "Cursor", bundle: "com.todesktop.230313mzl4w4u92" },
      ],
      /** @param {unknown} editors */
      parse(editors) {
        if (!Array.isArray(editors) || !editors.every(item =>
          typeof item?.label === "string" && item.label.trim() &&
          typeof item.bundle === "string" && /^[a-zA-Z0-9.-]+$/.test(item.bundle))) {
          throw new Error('Expected an "editors" array of { "label", "bundle" } entries.');
        }
        return editors;
      },
    },
  ],
};
