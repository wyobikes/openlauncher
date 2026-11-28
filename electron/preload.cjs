// Preload for the launcher interface (not for browser tabs): exposes the bridge
// connection details, native dialogs and the embedded-browser controls.
const { contextBridge, ipcRenderer } = require("electron");

const config = ipcRenderer.sendSync("bridge:config");

contextBridge.exposeInMainWorld("openLauncher", {
  electron: true,
  bridge: config.bridge,
  version: config.version,
  dialogOpen: (options) => ipcRenderer.invoke("dialog:open", options),
  confirm: (message, options) => ipcRenderer.invoke("dialog:confirm", message, options),
  openUrl: (url) => ipcRenderer.invoke("opener:url", url),
  browser: {
    show: (rect) => ipcRenderer.invoke("browser:show", rect),
    bounds: (rect) => ipcRenderer.invoke("browser:bounds", rect),
    hide: () => ipcRenderer.invoke("browser:hide"),
    newTab: (url) => ipcRenderer.invoke("browser:new-tab", url),
    closeTab: (id) => ipcRenderer.invoke("browser:close-tab", id),
    selectTab: (id) => ipcRenderer.invoke("browser:select-tab", id),
    navigate: (url) => ipcRenderer.invoke("browser:navigate", url),
    action: (action) => ipcRenderer.invoke("browser:action", action),
    toggleAdblock: () => ipcRenderer.invoke("browser:toggle-adblock"),
    currentUrl: () => ipcRenderer.invoke("browser:current-url"),
    settingsChanged: () => ipcRenderer.invoke("browser:settings-changed"),
    onTabs: (callback) => {
      const listener = (_e, data) => callback(data);
      ipcRenderer.on("browser:tabs", listener);
      return () => ipcRenderer.removeListener("browser:tabs", listener);
    },
    onFocusAddress: (callback) => {
      const listener = () => callback();
      ipcRenderer.on("browser:focus-address", listener);
      return () => ipcRenderer.removeListener("browser:focus-address", listener);
    },
  },
});
