export default {
  mod: "hj-agents",
  title: "Agents",
  icon: "mods/workspace-chrome/server.svg",
  envVars: ["HERDR_MOD_HJ_AGENTS_DIR"],
  file: "config.json",
  fields: [
    { key: "serversEnabled", type: "bool", default: true, label: "Show servers",
      description: "Discover local servers and list them alongside agents." },
  ],
};
