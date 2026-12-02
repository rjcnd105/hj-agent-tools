export default {
  mod: "hj-changes",
  title: "Changes",
  icon: "mods/workspace-chrome/git-compare.svg",
  envVars: ["HERDR_MOD_HJ_CHANGES_DIR"],
  file: "config.json",
  enable: true,
  fields: [
    { key: "maxWorktrees", type: "int", default: 8, min: 1, label: "Worktree limit",
      description: "Maximum number of additional worktrees to show." },
  ],
};
