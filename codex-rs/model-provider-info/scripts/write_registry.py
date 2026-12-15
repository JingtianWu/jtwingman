#!/usr/bin/env python3
"""Writes JT's provider registry from OpenClaw's provider manifests.

Usage: python3 write_registry.py <openclaw checkout> [<output>]

Reads every `extensions/*/openclaw.plugin.json` and keeps, per provider, what JT uses: its
name, wire API, base URL, environment keys, request family, auth aliases, connection methods
and static model catalog; and every manifest's endpoint classes.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

DEFAULT_OUTPUT = Path(__file__).resolve().parent.parent / "src" / "registry.json"
# What the manifests do not say, kept by hand (see its comment).
CODE_DEFINED_PROVIDERS = Path(__file__).resolve().parent / "code_defined_providers.json"

# A sign-in through another project's registered client, which JT cannot use.
OPENCLAW_ONLY_METHODS = {"siwc"}

# Sign-ins that work only by presenting JT as another company's app; JT takes API keys there.
IMPERSONATING_METHODS = {
    ("anthropic", "cli"),
    ("anthropic", "setup-token"),
    ("radius", "oauth"),
    ("xai", "device-code"),
    ("xai", "oauth"),
}

# Providers with no way in but such a sign-in (`REMOVED_PROVIDERS` in `src/lib.rs`).
REMOVED_PROVIDERS = {"github-copilot", "copilot-proxy", "minimax-portal"}
REMOVED_ENDPOINT_CLASSES = {"github-copilot-native"}
REMOVED_ENDPOINT_BASE_URLS = {"https://cli-chat-proxy.grok.com/v1"}

# JT names itself, with the app's version, to services whose manifest entry sends a user agent.
PACKAGE_SCRIPT = Path(__file__).resolve().parents[3] / "scripts" / "package-mac-app.sh"

# Setup metadata also names non-credential inputs. They are neither bearer tokens nor secrets
# to withhold from the commands JT runs.
NON_CREDENTIAL_ENV_VARS = {
    "AZURE_SPEECH_REGION",
    "SPEECH_REGION",
    "VOLCENGINE_TTS_APPID",
}


# Self-hosted servers whose endpoint the extension's code, not its manifest, defines:
# the file and constant holding the default base URL, the path the inference API adds to
# it, and the API the server speaks.
SELF_HOSTED_DEFAULTS = {
    "vllm": (
        "extensions/vllm/defaults.ts",
        "VLLM_DEFAULT_BASE_URL",
        "",
        "openai-completions",
    ),
    "sglang": (
        "extensions/sglang/defaults.ts",
        "SGLANG_DEFAULT_BASE_URL",
        "",
        "openai-completions",
    ),
    "llama-cpp": (
        "extensions/llama-cpp/src/external-server/defaults.ts",
        "LLAMA_SERVER_DEFAULT_ORIGIN",
        "/v1",
        "openai-completions",
    ),
    "lmstudio": (
        "extensions/lmstudio/src/defaults.ts",
        "LMSTUDIO_DEFAULT_BASE_URL",
        "/v1",
        "openai-completions",
    ),
    "ollama": (
        "extensions/ollama/src/defaults.ts",
        "OLLAMA_DEFAULT_BASE_URL",
        "",
        "ollama",
    ),
}


def read_constant(path, name):
    """A string constant's value in an extension's TypeScript source."""
    match = re.search(rf'export const {name} = "([^"]+)";', path.read_text())
    if not match:
        sys.exit(f"{name} not found in {path}")
    return match.group(1)


def jt_text(text):
    """UI text names the app it runs in: JT."""
    return text.replace("OpenClaw", "JT")


def model_entry(model, provider_api, provider_base_url):
    entry = {
        "id": model["id"],
        "name": model.get("name", model["id"]),
        "reasoning": bool(model.get("reasoning", False)),
        "input": model.get("input", ["text"]),
    }
    if model.get("api") and model["api"] != provider_api:
        entry["api"] = model["api"]
    # A model served at another base than its provider's (OpenCode's Anthropic models).
    if model.get("baseUrl") and model["baseUrl"] != provider_base_url:
        entry["baseUrl"] = model["baseUrl"]
    for source, target in (
        ("contextWindow", "contextWindow"),
        ("maxTokens", "maxTokens"),
    ):
        if isinstance(model.get(source), int):
            entry[target] = model[source]
    if model.get("status"):
        entry["status"] = model["status"]
    # Request shaping reads the model's compatibility flags and thinking-level mapping.
    if model.get("compat"):
        entry["compat"] = model["compat"]
    if model.get("thinkingLevelMap"):
        entry["thinkingLevelMap"] = model["thinkingLevelMap"]
    return entry


def connect_method(choice):
    method = {
        "id": choice["choiceId"],
        "method": choice.get("method", ""),
        "label": jt_text(choice.get("choiceLabel", choice["choiceId"])),
        "featured": bool(choice.get("onboardingFeatured", False)),
        "priority": choice.get("assistantPriority", 0),
    }
    if choice.get("choiceHint"):
        method["hint"] = jt_text(choice["choiceHint"])
    if choice.get("groupLabel"):
        method["group"] = choice["groupLabel"]
    return method


def main():
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    openclaw = Path(sys.argv[1]).resolve()
    output = Path(sys.argv[2]) if len(sys.argv) == 3 else DEFAULT_OUTPUT
    version = subprocess.run(
        ["git", "-C", str(openclaw), "describe", "--tags"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()

    app_version = re.search(
        r'^JT_VERSION="([^"]+)"', PACKAGE_SCRIPT.read_text(), re.MULTILINE
    ).group(1)
    user_agent = f"JTWingman/{app_version}"

    providers = {}
    endpoints = []

    def provider(provider_id):
        return providers.setdefault(
            provider_id,
            {
                "id": provider_id,
                "name": "",
                "envVars": [],
                "authAliases": [],
                "connect": [],
                "models": [],
            },
        )

    for manifest_path in sorted(openclaw.glob("extensions/*/openclaw.plugin.json")):
        manifest = json.loads(manifest_path.read_text())
        for rule in manifest.get("providerEndpoints") or []:
            if rule.get("endpointClass") in REMOVED_ENDPOINT_CLASSES:
                continue
            if REMOVED_ENDPOINT_BASE_URLS.intersection(rule.get("baseUrls") or []):
                continue
            endpoints.append(
                {
                    key: rule[key]
                    for key in ("endpointClass", "hosts", "hostSuffixes", "baseUrls")
                    if key in rule
                }
            )
        for provider_id, request in (
            (manifest.get("providerRequest") or {}).get("providers") or {}
        ).items():
            entry = provider(provider_id)
            if request.get("family"):
                entry["family"] = request["family"]
            if request.get("compatibilityFamily"):
                entry["compatibilityFamily"] = request["compatibilityFamily"]
            if (request.get("openAICompletions") or {}).get("supportsStreamingUsage"):
                entry["supportsStreamingUsage"] = True
        for alias, target in (manifest.get("providerAuthAliases") or {}).items():
            # An alias names the provider whose credentials it uses, or only on some base URLs.
            if isinstance(target, str):
                provider(target)["authAliases"].append({"alias": alias})
            else:
                provider(target["provider"])["authAliases"].append(
                    {"alias": alias, "baseUrls": target.get("baseUrls") or []}
                )
        for setup in (manifest.get("setup") or {}).get("providers") or []:
            provider(setup["id"])["envVars"].extend(
                name
                for name in setup.get("envVars") or []
                if name not in NON_CREDENTIAL_ENV_VARS
            )
        for choice in manifest.get("providerAuthChoices") or []:
            if choice.get("method") in OPENCLAW_ONLY_METHODS:
                continue
            if (choice["provider"], choice.get("method")) in IMPERSONATING_METHODS:
                continue
            entry = provider(choice["provider"])
            entry["connect"].append(connect_method(choice))
            if not entry["name"] and choice.get("groupLabel"):
                entry["name"] = choice["groupLabel"]
        for provider_id, catalog in (
            (manifest.get("modelCatalog") or {}).get("providers") or {}
        ).items():
            entry = provider(provider_id)
            if catalog.get("api"):
                entry["api"] = catalog["api"]
            if catalog.get("baseUrl"):
                entry["baseUrl"] = catalog["baseUrl"]
            if catalog.get("headers"):
                entry["headers"] = {
                    name: user_agent if name.lower() == "user-agent" else value
                    for name, value in catalog["headers"].items()
                }
            if catalog.get("defaultModel"):
                entry["defaultModel"] = catalog["defaultModel"]
            entry["models"] = [
                model_entry(model, catalog.get("api"), catalog.get("baseUrl"))
                for model in catalog.get("models") or []
            ]
        # Providers whose models are listed by the server at run time, not the manifest.
        for provider_id, mode in (
            (manifest.get("modelCatalog") or {}).get("discovery") or {}
        ).items():
            provider(provider_id)["discovery"] = mode

    for provider_id, (path, constant, suffix, api) in SELF_HOSTED_DEFAULTS.items():
        entry = provider(provider_id)
        entry["api"] = api
        entry["baseUrl"] = read_constant(openclaw / path, constant) + suffix
        entry["selfHosted"] = True

    # Providers whose wire API, base URL and models the extension's code defines.
    code_defined = json.loads(CODE_DEFINED_PROVIDERS.read_text())["providers"]
    for provider_id, defined in code_defined.items():
        entry = provider(provider_id)
        for key in (
            "name",
            "api",
            "baseUrl",
            "defaultModel",
            "liveCatalog",
            "methodBaseUrls",
            "keyFields",
            "keyBaseUrl",
            "modelsFromCredential",
            "modelsFromService",
            "envVars",
        ):
            if defined.get(key):
                entry[key] = defined[key]
        # A provider served through another's catalog lists that provider's models.
        if defined.get("modelsFrom"):
            entry["models"] = [
                dict(model) for model in provider(defined["modelsFrom"])["models"]
            ]
        # A provider whose manifest lists its models keeps them.
        if "models" in defined:
            entry["models"] = [
                model_entry(model, entry["api"], entry["baseUrl"])
                for model in defined["models"]
            ]
            for model, source in zip(entry["models"], defined["models"]):
                if source.get("compat"):
                    model["compat"] = source["compat"]

    for provider_id in REMOVED_PROVIDERS:
        providers.pop(provider_id, None)

    registry = {
        "source": f"OpenClaw {version}",
        "providers": [providers[provider_id] for provider_id in sorted(providers)],
        "endpoints": endpoints,
    }
    for entry in registry["providers"]:
        entry["envVars"] = list(dict.fromkeys(entry["envVars"]))
        entry["authAliases"] = sorted(
            entry["authAliases"], key=lambda alias: alias["alias"]
        )
        if not entry["name"]:
            entry["name"] = entry["id"]
    output.write_text(json.dumps(registry, indent=1, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    main()
