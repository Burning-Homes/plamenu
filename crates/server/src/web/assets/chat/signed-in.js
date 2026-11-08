if (window.opener) {
  window.opener.postMessage({
    type: 'xxivchat:oauth-complete',
    ok: true,
    frameSession: document.currentScript.dataset.frameSession
  }, window.location.origin)
  window.close()
}
