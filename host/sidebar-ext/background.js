chrome.runtime.onInstalled.addListener(() => {
  if (chrome.sidePanel && chrome.sidePanel.setPanelBehavior) {
    chrome.sidePanel.setPanelBehavior({ openPanelOnActionClick: true }).catch(() => {});
  }
});

const tabMeta = new Map();

function rememberTab(tab) {
  if (!tab || tab.id === undefined) return;
  tabMeta.set(tab.id, {
    url: tab.url || tab.pendingUrl || "",
    title: tab.title || ""
  });
}

function logHarnessEvent(op, payloadObj) {
  const line = `${op} ${JSON.stringify(payloadObj)}`;
  fetch("http://127.0.0.1:9445/record", {
    method: "POST",
    body: line
  }).catch(() => {});
}

chrome.tabs.query({}, (tabs) => {
  for (const t of tabs || []) rememberTab(t);
});

chrome.tabs.onCreated.addListener((tab) => {
  rememberTab(tab);
  if (chrome.sidePanel && chrome.sidePanel.open && tab.windowId !== undefined) {
    chrome.sidePanel.open({ windowId: tab.windowId }).catch(() => {});
  }
  logHarnessEvent("tab_open", {
    tabId: tab.id,
    windowId: tab.windowId,
    url: tab.url || tab.pendingUrl || ""
  });
});

chrome.tabs.onUpdated.addListener((tabId, changeInfo, tab) => {
  if (changeInfo.url || changeInfo.title || changeInfo.status === "complete") {
    rememberTab(tab);
  }
});

chrome.tabs.onActivated.addListener(async (activeInfo) => {
  try {
    const tab = await chrome.tabs.get(activeInfo.tabId);
    rememberTab(tab);
    logHarnessEvent("tab_switch", {
      tabId: activeInfo.tabId,
      windowId: activeInfo.windowId,
      url: tab.url || tab.pendingUrl || "",
      title: tab.title || ""
    });
  } catch {}
});

chrome.tabs.onRemoved.addListener((tabId, removeInfo) => {
  const meta = tabMeta.get(tabId) || { url: "", title: "" };
  tabMeta.delete(tabId);
  logHarnessEvent("tab_close", {
    tabId,
    windowId: removeInfo.windowId,
    isWindowClosing: !!removeInfo.isWindowClosing,
    url: meta.url,
    title: meta.title
  });
});
