import { mountStandalone } from './client.js'

const root = document.getElementById('xxivchat-standalone')

if (root) {
  mountStandalone({
    root,
    videoUuid: root.dataset.videoUuid,
    mode: root.dataset.mode,
    baseRoute: root.dataset.routerBase,
    staticBase: root.dataset.staticBase
  }).catch(error => {
    console.error('[XXIV Chat] Could not open standalone chat.', error)
    root.replaceChildren(Object.assign(document.createElement('p'), {
      className: 'xxivchat-standalone__error',
      textContent: error.message || window.plamenuText("chat-could-not-open-this-chat")
    }))
  })
}
