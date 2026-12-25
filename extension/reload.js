// A toolbar popup can disappear without firing pagehide. Its port disconnects
// when the popup closes, so an update never interrupts a rule being edited.
chrome.runtime.onConnect.addListener(port => {
  if (port.name !== 'reload-on-close' ||
      port.sender?.id !== chrome.runtime.id ||
      port.sender.url !== chrome.runtime.getURL('index.html')) return
  port.onMessage.addListener(() => {}) // Keep this worker alive during long edits.
  port.onDisconnect.addListener(() => chrome.runtime.reload())
})
