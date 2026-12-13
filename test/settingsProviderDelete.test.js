import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import axios from "axios";
import { apiClient } from "../src/services/api.js";
import {
  cachedListProviders,
  invalidateSettings,
  invalidateSettingsKey,
  setSettingsUser
} from "../src/services/settingsCache.js";

const read = path => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");

test("the delete handler invalidates the providers cache before refreshing", () => {
  const source = read("src/SettingsPage.jsx");
  const start = source.indexOf("async function deleteProviderConfig()");
  assert.ok(start > 0);
  const end = source.indexOf("\n  if (loading)", start);
  assert.ok(end > start);
  const handler = source.slice(start, end);
  const removeAt = handler.indexOf("await removeProvider(provider.configId)");
  const invalidateAt = handler.indexOf("invalidateSettingsKey('settings/providers')");
  const refreshAt = handler.indexOf("refresh().catch");
  assert.ok(removeAt > 0, "backend deletion is awaited");
  assert.ok(invalidateAt > removeAt, "cache invalidated after confirmed deletion");
  assert.ok(refreshAt > invalidateAt, "refresh happens after invalidation, so stale cache cannot resurrect it");
});

test("invalidating the providers key forces a fresh list fetch", async () => {
  const originalBaseURL = apiClient.defaults.baseURL;
  const originalAdapter = apiClient.defaults.adapter;
  let listCalls = 0;
  let includeDeleted = true;
  apiClient.defaults.baseURL = "https://api.example.test/api";
  apiClient.defaults.adapter = async config => {
    if (String(config.url).includes("/settings/providers")) {
      listCalls += 1;
      const providers = includeDeleted
        ? [{ configId: "openrouter", provider: "OpenRouter1" }, { configId: "fake", provider: "Fake QA Provider" }]
        : [{ configId: "fake", provider: "Fake QA Provider" }];
      return {
        data: { providers, activeProviderId: "fake", activeConfigId: "fake" },
        status: 200, statusText: "OK", headers: {}, config
      };
    }
    return { data: {}, status: 200, statusText: "OK", headers: {}, config };
  };
  try {
    invalidateSettings();
    setSettingsUser("delete-test-user");
    const first = await cachedListProviders();
    assert.equal(first.providers.length, 2);
    assert.equal(listCalls, 1);

    // The bug shape: backend deleted it, but a plain re-read serves the cache.
    includeDeleted = false;
    const stale = await cachedListProviders();
    assert.equal(stale.providers.length, 2, "without invalidation the cache resurrects the deleted provider");
    assert.equal(listCalls, 1);

    invalidateSettingsKey("settings/providers");
    const fresh = await cachedListProviders();
    assert.equal(fresh.providers.length, 1);
    assert.equal(fresh.providers[0].configId, "fake");
    assert.equal(listCalls, 2, "invalidation forced a fresh fetch");
  } finally {
    apiClient.defaults.baseURL = originalBaseURL;
    apiClient.defaults.adapter = originalAdapter;
    invalidateSettings();
    setSettingsUser(null);
  }
});

test("a provider-list request already in flight cannot repopulate the cache after deletion", async () => {
  const originalBaseURL = apiClient.defaults.baseURL;
  const originalAdapter = apiClient.defaults.adapter;
  let listCalls = 0;
  let releaseFirst;
  const firstResponse = new Promise(resolve => { releaseFirst = resolve; });
  const responseFor = (config, providers) => ({
    data: { providers, activeProviderId: "fake", activeConfigId: "fake" },
    status: 200, statusText: "OK", headers: {}, config
  });
  apiClient.defaults.baseURL = "https://api.example.test/api";
  apiClient.defaults.adapter = async config => {
    if (!String(config.url).includes("/settings/providers")) {
      return { data: {}, status: 200, statusText: "OK", headers: {}, config };
    }
    listCalls += 1;
    if (listCalls === 1) {
      await firstResponse;
      return responseFor(config, [
        { configId: "openrouter", provider: "OpenRouter1" },
        { configId: "fake", provider: "Fake QA Provider" }
      ]);
    }
    return responseFor(config, [{ configId: "fake", provider: "Fake QA Provider" }]);
  };
  try {
    invalidateSettings();
    setSettingsUser("delete-race-user");
    const pending = cachedListProviders();
    await new Promise(resolve => setTimeout(resolve, 0));
    assert.equal(listCalls, 1);
    invalidateSettingsKey("settings/providers");
    releaseFirst();
    await assert.rejects(pending, /Settings were updated|Cache invalidated|Request cancelled/);
    const fresh = await cachedListProviders();
    assert.deepEqual(fresh.providers.map(provider => provider.configId), ["fake"]);
    assert.equal(listCalls, 2);
  } finally {
    apiClient.defaults.baseURL = originalBaseURL;
    apiClient.defaults.adapter = originalAdapter;
    invalidateSettings();
    setSettingsUser(null);
  }
});
