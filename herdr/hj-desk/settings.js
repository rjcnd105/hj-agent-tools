export default {
  mod: "hj-desk",
  title: "hj-desk",
  icon: "mods/workspace-chrome/terminal.svg",
  envVars: ["HERDR_MOD_HJ_DESK_DIR"],
  file: "config.json",
  fields: [
    { key: "stateDir", type: "path", scope: "global", nullable: true, default: null, label: "hj-desk state folder",
      placeholder: "HJ_DESK_STATE or ~/.local/state/hj-desk", description: "Read Desk Snapshots from the snapshot folder inside this folder." },
  ],
};
