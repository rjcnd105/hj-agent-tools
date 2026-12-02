// Preserve existing file strings verbatim: a truthy explicit path or Azure scope must not
// silently become a fallback. The provider handling the setting decides how to use it.
/** @param {unknown} raw */
const fileString = (raw) => raw === null || typeof raw === "string" ? raw : undefined;

export default {
  mod: "hj-usage",
  title: "Usage",
  icon: "mods/hj-usage/gauge.svg",
  envVars: [],
  file: "config.json",
  enable: true,
  fields: [
    { key: "openrouter.keyFile", type: "path", default: "~/.config/sops-nix/secrets/rendered/env/OPENROUTER_API_KEY.env", label: "OpenRouter API key file",
      description: "File that contains OPENROUTER_API_KEY.", parse: fileString },
    { key: "openrouter.managementKeyFile", type: "path", nullable: true, default: null, label: "OpenRouter management key file",
      placeholder: "None · Week uses Monday–Sunday UTC",
      description: "Optional key file for usage activity across all API keys.", parse: fileString },
    { key: "azure.credentialsFile", type: "path", default: "~/.config/sops-nix/secrets/rendered/env/AZURE_COST.env", label: "Azure credentials file",
      description: "Optional service principal credentials file for Azure Cost Management.", parse: fileString },
    { key: "azure.subscriptionId", type: "text", nullable: true, default: null, label: "Azure subscription ID",
      placeholder: "From credentials file or az account",
      description: "Subscription used when no explicit cost scope is set.", parse: fileString },
    { key: "azure.scope", type: "text", nullable: true, default: null, label: "Azure cost scope",
      placeholder: "From credentials file or subscription",
      description: "Azure Cost Management subscription, billing, or management scope.", parse: fileString },
    { key: "azure.services", type: "custom", label: "Azure services",
      description: "Azure service names to include in cost totals. An empty list includes all services.",
      default: ["Foundry Tools", "Foundry Models", "Foundry IQ", "Cognitive Services", "Azure OpenAI", "Azure AI Services", "Azure Machine Learning"],
      /** @param {unknown} raw */
      parse(raw) {
        return Array.isArray(raw) ? raw.filter((item) => typeof item === "string" && item.trim()).map((item) => item.trim()) : undefined;
      },
    },
  ],
};
