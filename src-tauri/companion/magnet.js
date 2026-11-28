// Clicks on magnet: links go to Open Launcher instead of asking to open another app.
document.addEventListener(
  "click",
  (event) => {
    const link = event.target && event.target.closest && event.target.closest('a[href^="magnet:"]');
    if (!link) return;
    event.preventDefault();
    event.stopPropagation();
    chrome.runtime.sendMessage({ type: "magnet", url: link.href });
  },
  true,
);
