const CONTAINER_ID = 'xxivchat-container'
const GUEST_KEY = 'xxivchat:guest'
const GUEST_NAME_KEY = 'xxivchat:last-guest-name'
const FEDIVERSE_INSTANCE_KEY = 'xxivchat:last-fediverse-instance'
const FONT_SIZE_KEY = 'xxivchat:font-size'
const PREFERENCES_KEY = 'xxivchat:preferences'
const COMPOSER_HEIGHT_KEY = 'xxivchat:composer-height'
const PANEL_WIDTH_KEY = 'xxivchat:panel-width'
const WINDOWED_PRESENTATION_KEY = 'xxivchat:windowed-presentation'
const FULLSCREEN_PRESENTATION_KEY = 'xxivchat:fullscreen-presentation'
const LEGACY_PRESENTATION_KEY = 'xxivchat:presentation'
const FONT_SIZES = [14, 16, 18, 20]
const DEFAULT_COMPOSER_HEIGHT = 42
const MIN_PANEL_WIDTH = 240
const MAX_PANEL_WIDTH = 720
const MAX_MESSAGE_LENGTH = 1000
const MAX_MESSAGE_LINES = 6
const LINK_MODES = new Set(['accounts', 'moderators', 'peertube', 'everyone'])
const CONNECTION_TIMEOUT_MS = 15000
const CONNECTION_HEALTH_INTERVAL_MS = 20000
const RESUME_PROBE_TIMEOUT_MS = 5000
const RECONNECT_MIN_DELAY_MS = 1000
const RECONNECT_MAX_DELAY_MS = 10000
const DEFAULT_OVERLAY_BACKGROUND_TRANSPARENCY = 40
const MAX_OVERLAY_FOREGROUND_TRANSPARENCY = 40
const DEFAULT_PREFERENCES = Object.freeze({
  fontSize: 14,
  showTime: true,
  timeFormat: '24',
  showSeconds: false,
  showSystemMessages: false,
  expandTallMessages: false,
  avatarMode: 'compact',
  theme: 'plamenu',
  overlayBackgroundTransparency: DEFAULT_OVERLAY_BACKGROUND_TRANSPARENCY,
  overlayForegroundTransparency: 0
})
const SCROLL_BOTTOM_THRESHOLD = 96
const LEGACY_MUTED_KEY = 'xxivchat:muted'

async function parentIdentity () {
  if (window.parent === window || !window.crypto?.randomUUID) return undefined
  // Same-origin embeds use the room's existing account session.
  try { if (window.parent.location.origin === location.origin) return undefined } catch {}
  const nonce = window.crypto.randomUUID()
  return new Promise(resolve => {
    const finish = proof => {
      clearTimeout(timer)
      window.removeEventListener('message', receive)
      resolve(proof)
    }
    const receive = event => {
      if (event.source === window.parent && event.data?.type === 'xxivchat:identity' &&
          event.data.nonce === nonce && event.data.proof?.issuer === event.origin) finish(event.data.proof)

    }
    const timer = setTimeout(() => finish(undefined), 1500)
    window.addEventListener('message', receive)
    window.parent.postMessage({ type: 'xxivchat:request-identity', nonce }, '*')
  })
}

class ChatClient {
  constructor ({ options, video, room, container, baseRoute, mode = 'embedded' }) {
    this.options = options
    this.video = video
    this.room = room
    this.container = container
    this.baseRoute = baseRoute
    this.mode = mode
    this.overlay = mode === 'overlay'
    this.assetBase = `${options.peertubeHelpers.getBaseStaticRoute().replace(/\/$/, '')}/images`
    this.socket = null
    this.destroyed = false
    this.self = null
    this.users = []
    this.messages = new Map()
    this.currentSettings = null
    this.reconnectTimer = null
    this.reconnectFailures = 0
    this.reconnectNoticeShown = false
    this.connectionAttempt = 0
    this.connectionReady = false
    this.connectionAbortController = null
    this.connectionWatchdogTimer = null
    this.connectionHealthTimer = null
    this.resumeProbeTimer = null
    this.resumeRecoveryTimer = null
    this.resumeRecoveryForce = false
    this.pendingSocketPayloads = []
    this.moderationPanel = null
    this.moderationPanelRequested = false
    this.usersPanel = null
    this.preferencesPanel = null
    this.profilePanel = null
    this.actionMenu = null
    this.messageEditor = null
    this.mentionAutocomplete = null
    this.popupSequence = 0
    this.outsideMenuHandler = null
    this.viewerOnly = false
    this.preferences = this.overlay
      ? { ...DEFAULT_PREFERENCES, fontSize: 18, theme: 'contrast-dark' }
      : loadPreferences()
    this.stickToBottom = true
    this.loadingHistory = false
    this.scrollFrame = null
    this.userScrollIntentUntil = 0
    this.messagePointerType = null
    this.messagePointerEndHandler = event => this.endMessagePointerScroll(event)
    this.messagesResizeObserver = null
    this.pendingClampEntries = new Set()
    this.clampFrame = null
    this.clampResizeTimer = null
    this.placeholder = container.parentElement
    this.placeholderHost = this.placeholder?.closest('my-plugin-placeholder') || this.placeholder
    this.player = null
    this.playerElement = null
    this.playerChatButton = null
    this.playerControlBar = null
    this.playerControlsResizeObserver = null
    this.fullscreenActive = false
    this.fullscreenChatVisible = true
    const presentations = loadPresentations()
    this.windowedPresentation = presentations.windowed
    this.fullscreenPresentation = presentations.fullscreen
    this.preFullscreenCollapsed = false
    this.panelWidth = loadPanelWidth()
    this.visibilityChangeHandler = () => this.onVisibilityChange()
    this.onlineHandler = () => this.queueConnectionRecovery(true)
    this.offlineHandler = () => this.onOffline()
    this.pageShowHandler = event => {
      if (event.persisted) this.queueConnectionRecovery(true)
    }
    this.pageHideHandler = event => {
      if (!event.persisted) this.destroy()
    }
  }

  async start () {
    this.renderShell()
    if (this.mode === 'standalone' && window.parent !== window) this.bindFrameLayout()
    this.bindConnectionLifecycle()
    if (this.overlay) {
      try {
        await this.connect({ viewerOnly: true })
      } catch (error) {
        this.handleConnectionFailure(error)
      }
      return
    }
    try {
      await this.connect()
    } catch (error) {
      if (!error.status) {
        this.handleConnectionFailure(error)
        return
      }
      if (loadGuest() && error.status === 401) clearGuest()
      this.pendingNotice = error.message
      try {
        await this.connect({ viewerOnly: true })
      } catch (fallbackError) {
        this.handleConnectionFailure(fallbackError)
      }
    }
  }

  renderShell () {
    this.applyPreferences()
    this.applyPanelWidth()
    this.status = element('span', { className: 'xxivchat__status', textContent: window.plamenuText("chat-connecting") })
    this.roleMark = element('span', { className: 'xxivchat__role-mark', hidden: true })
    this.messagesElement = element('ol', { className: 'xxivchat__messages', ariaLive: 'polite' })
    this.messagesElement.addEventListener('scroll', () => this.onMessageScroll(), { passive: true })
    this.messagesElement.addEventListener('wheel', () => this.markUserScrollIntent(), { passive: true })
    this.messagesElement.addEventListener('pointerdown', event => this.beginMessagePointerScroll(event), { passive: true })
    this.messagesElement.addEventListener('keydown', event => this.onMessageScrollKey(event), { passive: true })
    this.container.addEventListener('scroll', event => {
      if (this.actionMenu && event.target !== this.actionMenu) this.closeActionMenu()
    }, true)
    this.jumpLatestButton = this.overlay
      ? element('span', { hidden: true })
      : button(window.plamenuText("chat-latest"), window.plamenuText("chat-jump-to-latest-messages"), () => this.scrollToBottom())
    if (!this.overlay) this.jumpLatestButton.className = 'xxivchat__jump-latest'
    this.jumpLatestButton.hidden = true
    this.content = element('div', { className: 'xxivchat__content' }, [this.messagesElement, this.jumpLatestButton])

    if (typeof window.ResizeObserver === 'function') {
      this.messagesResizeObserver = new window.ResizeObserver(() => {
        clearTimeout(this.clampResizeTimer)
        this.clampResizeTimer = window.setTimeout(() => this.updateMessageClamp(), 120)
        if (this.stickToBottom) this.scrollToBottom()
      })
      this.messagesResizeObserver.observe(this.messagesElement)
    }

    if (this.overlay) {
      this.container.append(this.content)
      return
    }

    this.onlineCount = element('span', { className: 'xxivchat__online-count', textContent: '0' })
    this.usersButton = button('', window.plamenuText("chat-show-users-in-chat"), () => this.toggleUsersPanel())
    this.usersButton.className = 'xxivchat__icon-button xxivchat__users-button'
    this.usersButton.append(this.icon('users'), this.onlineCount)

    this.moderationButton = button('', window.plamenuText("chat-channel-moderation"), () => this.toggleModerationPanel())
    this.moderationButton.className = 'xxivchat__icon-button xxivchat__moderation-button'
    this.moderationButton.append(this.icon('shield'))
    this.moderationButton.hidden = true

    this.preferencesButton = button('', window.plamenuText("chat-chat-display-settings"), () => this.togglePreferencesPanel())
    this.preferencesButton.className = 'xxivchat__icon-button xxivchat__preferences-button'
    this.preferencesButton.append(this.icon('settings'))

    this.presentationButton = button('', window.plamenuText("chat-overlay-chat-on-video"), () => this.togglePresentation())
    this.presentationButton.className = 'xxivchat__icon-button xxivchat__presentation-button'
    this.presentationButton.hidden = true
    this.presentationButton.append(this.icon('overlay', window.plamenuText("chat-overlay-chat")))

    this.signOutButton = button('', window.plamenuText("chat-leave-chat-identity"), () => this.signOut())
    this.signOutButton.className = 'xxivchat__icon-button xxivchat__signout-button'
    this.signOutButton.append(this.icon('logout', window.plamenuText("chat-leave-chat-identity")))
    this.signOutButton.hidden = true

    this.collapseButton = button('', window.plamenuText("chat-collapse-chat"), () => this.toggleCollapse())
    this.collapseButton.className = 'xxivchat__icon-button xxivchat__collapse-button'
    this.collapseButton.append(
      this.icon('chevron'),
      element('span', { className: 'xxivchat__collapse-label', textContent: window.plamenuText("chat-chat") })
    )
    this.updateCollapseButton(false)

    this.panelResizeButton = button('', window.plamenuText("chat-resize-chat-width"), event => event.preventDefault())
    this.panelResizeButton.className = 'xxivchat__panel-resize'
    this.panelResizeButton.setAttribute('aria-orientation', 'vertical')
    this.panelResizeButton.setAttribute('role', 'separator')
    this.panelResizeButton.addEventListener('pointerdown', event => this.startPanelResize(event))
    this.panelResizeButton.addEventListener('keydown', event => {
      if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return
      event.preventDefault()
      const currentWidth = this.panelWidth || this.container.getBoundingClientRect().width
      const change = event.key === 'ArrowLeft' ? 16 : -16
      this.setPanelWidth(currentWidth + change, true)
    })

    this.bar = element('header', { className: 'xxivchat__bar' }, [
      this.status,
      this.roleMark,
      element('span', { className: 'xxivchat__bar-spacer' }),
      this.presentationButton,
      this.usersButton,
      this.moderationButton,
      this.preferencesButton,
      this.signOutButton,
      this.collapseButton
    ])
    this.bar.addEventListener('click', event => {
      if (!this.container.classList.contains('xxivchat--collapsed')) return
      if (event.target.closest('.xxivchat__collapse-button')) return
      this.toggleCollapse()
    })
    this.container.append(
      this.panelResizeButton,
      this.bar,
      this.content
    )
    this.applyPanelWidth()
    this.layoutQuery = window.matchMedia('(min-width: 1101px)')
    this.layoutChangeHandler = () => this.updateCollapseButton(this.container.classList.contains('xxivchat--collapsed'))
    this.layoutQuery.addEventListener('change', this.layoutChangeHandler)
  }

  toggleCollapse () {
    if (this.fullscreenActive) {
      this.setFullscreenChatVisible(!this.fullscreenChatVisible)
      return
    }

    const collapsed = this.container.classList.toggle('xxivchat--collapsed')
    this.updateCollapseButton(collapsed)
    this.closeActionMenu()
    this.closePanels()
    if (!collapsed && this.stickToBottom) this.scheduleScrollToBottom()
    this.updatePlayerChatButton()
  }

  updateCollapseButton (collapsed) {
    this.collapseButton.ariaLabel = collapsed ? window.plamenuText("chat-expand-chat") : window.plamenuText("chat-collapse-chat")
    this.collapseButton.title = collapsed ? window.plamenuText("chat-expand-chat") : window.plamenuText("chat-collapse-chat")
  }

  applyPanelWidth () {
    if (Number.isFinite(this.panelWidth)) {
      const value = `${Math.round(this.panelWidth)}px`
      this.placeholderHost?.style.setProperty('--xxivchat-panel-width', value)
      this.playerElement?.style.setProperty('--xxivchat-panel-width', value)
    }
    const displayedWidth = this.panelWidth || this.container.getBoundingClientRect().width
    this.panelResizeButton?.setAttribute('aria-valuenow', String(Math.round(displayedWidth)))
    this.panelResizeButton?.setAttribute('aria-valuemin', String(MIN_PANEL_WIDTH))
    this.panelResizeButton?.setAttribute('aria-valuemax', String(this.maximumPanelWidth()))
  }

  maximumPanelWidth () {
    if (this.frameHost) return Math.max(MIN_PANEL_WIDTH, Math.min(MAX_PANEL_WIDTH, this.frameWidth / 2))
    const availableWidth = this.fullscreenActive || (this.currentPresentation() === 'overlay' && this.playerElement)
      ? this.playerElement?.clientWidth
      : this.placeholder?.closest('#video-wrapper')?.clientWidth
    return Math.round(Math.max(MIN_PANEL_WIDTH, Math.min(MAX_PANEL_WIDTH, (availableWidth || window.innerWidth) * 0.5)))
  }

  setPanelWidth (requestedWidth, persist = false) {
    const maximum = this.maximumPanelWidth()
    this.panelWidth = Math.round(Math.min(maximum, Math.max(MIN_PANEL_WIDTH, Number(requestedWidth) || MIN_PANEL_WIDTH)))
    this.applyPanelWidth()
    if (this.frameHost) this.applyPresentation()
    if (persist) savePanelWidth(this.panelWidth)
  }

  startPanelResize (event) {
    if (event.button !== 0) return
    const handle = event.currentTarget
    const pointerId = event.pointerId
    const touch = event.pointerType === 'touch'
    const startX = this.frameHost ? event.screenX : event.clientX
    const startY = event.clientY
    const startWidth = this.container.getBoundingClientRect().width
    let active = !touch
    if (active) {
      event.preventDefault()
      this.container.classList.add('xxivchat--panel-resizing')
    }
    const move = nextEvent => {
      if (nextEvent.pointerId !== pointerId) return
      const deltaX = startX - (this.frameHost ? nextEvent.screenX : nextEvent.clientX)
      const deltaY = startY - nextEvent.clientY
      if (!active) {
        if (Math.abs(deltaX) < 12 || Math.abs(deltaX) <= Math.abs(deltaY)) return
        active = true
        this.container.classList.add('xxivchat--panel-resizing')
      }
      nextEvent.preventDefault()
      this.setPanelWidth(startWidth + deltaX)
    }
    const stop = nextEvent => {
      if (nextEvent.pointerId !== pointerId) return
      handle.removeEventListener('pointermove', move)
      handle.removeEventListener('pointerup', stop)
      handle.removeEventListener('pointercancel', stop)
      this.container.classList.remove('xxivchat--panel-resizing')
      if (active) savePanelWidth(this.panelWidth || this.container.getBoundingClientRect().width)
      try { handle.releasePointerCapture(pointerId) } catch {}
    }
    handle.addEventListener('pointermove', move)
    handle.addEventListener('pointerup', stop)
    handle.addEventListener('pointercancel', stop)
    try { handle.setPointerCapture(pointerId) } catch {}
  }

  attachPlayer (player) {
    if (this.overlay || !player?.el?.()) return
    if (this.player === player && this.playerChatButton?.isConnected) {
      this.syncPlayerFullscreen()
      this.applyPresentation()
      return
    }

    this.detachPlayer()
    this.player = player
    this.playerElement = player.el()
    this.applyPanelWidth()

    const controlBar = player.controlBar?.el?.() || this.playerElement.querySelector('.vjs-control-bar')
    const fullscreenButton = controlBar?.querySelector('.vjs-fullscreen-control')
    if (!controlBar || !fullscreenButton) return
    this.playerControlBar = controlBar
    if (typeof window.ResizeObserver === 'function') {
      this.playerControlsResizeObserver = new window.ResizeObserver(() => this.updatePlayerControlInset())
      this.playerControlsResizeObserver.observe(controlBar)
    }

    controlBar.querySelector('.vjs-xxivchat-control')?.remove()
    this.playerChatButton = button('', window.plamenuText("chat-hide-chat"), () => {
      if (this.fullscreenActive) this.setFullscreenChatVisible(!this.fullscreenChatVisible)
      else this.toggleCollapse()
    })
    this.playerChatButton.className = 'vjs-xxivchat-control vjs-control vjs-button'
    this.playerChatButton.append(element('span', {
      className: 'xxivchat__player-chat-glyph',
      ariaHidden: true
    }))
    this.playerChatButton.style.setProperty('--xxiv-player-chat-icon', `url("${this.assetBase}/chat.svg")`)
    controlBar.insertBefore(this.playerChatButton, fullscreenButton)

    this.fullscreenChangeHandler = () => this.syncPlayerFullscreen()
    player.on('fullscreenchange', this.fullscreenChangeHandler)
    this.syncPlayerFullscreen()
    this.applyPresentation()
  }

  updatePlayerControlInset () {
    if (!this.playerElement || !this.playerControlBar) return
    const height = Math.ceil(this.playerControlBar.getBoundingClientRect().height)
    if (height > 0) this.playerElement.style.setProperty('--xxivchat-player-controls-height', `${height}px`)
  }

  detachPlayer () {
    if (this.fullscreenActive) this.leavePlayerFullscreen()
    if (this.player && this.fullscreenChangeHandler) {
      this.player.off('fullscreenchange', this.fullscreenChangeHandler)
    }
    this.playerElement?.classList.remove('xxivchat-player--chat-visible')
    this.playerElement?.classList.remove('xxivchat-player--chat-hidden')
    this.playerElement?.classList.remove('xxivchat-player--chat-overlay')
    this.container.classList.remove('xxivchat--player-overlay')
    if (this.presentationButton) this.presentationButton.hidden = true
    if (this.placeholder?.isConnected && this.container.parentElement === this.playerElement) this.placeholder.append(this.container)
    this.playerControlsResizeObserver?.disconnect()
    this.playerControlsResizeObserver = null
    this.playerControlBar = null
    this.playerElement?.style.removeProperty('--xxivchat-panel-width')
    this.playerElement?.style.removeProperty('--xxivchat-player-controls-height')
    this.playerChatButton?.remove()
    this.playerChatButton = null
    this.playerElement = null
    this.player = null
    this.fullscreenChangeHandler = null
  }

  syncPlayerFullscreen () {
    if (!this.player || !this.playerElement) return
    const fullscreen = Boolean(this.player.isFullscreen?.() || this.playerElement.classList.contains('vjs-fullscreen'))
    if (fullscreen === this.fullscreenActive) {
      this.updatePlayerChatButton()
      return
    }

    if (fullscreen) this.enterPlayerFullscreen()
    else this.leavePlayerFullscreen()
  }

  enterPlayerFullscreen () {
    if (!this.playerElement) return
    const scrollPosition = this.captureMessageScrollPosition()
    this.fullscreenActive = true
    this.preFullscreenCollapsed = this.container.classList.contains('xxivchat--collapsed')
    this.fullscreenChatVisible = !this.preFullscreenCollapsed
    this.container.classList.remove('xxivchat--collapsed')
    this.container.classList.add('xxivchat--player-fullscreen')
    this.playerElement.append(this.container)
    this.applyPanelWidth()
    this.updatePlayerControlInset()
    this.applyPresentation()
    this.setFullscreenChatVisible(this.fullscreenChatVisible)
    if (this.fullscreenChatVisible) this.restoreMessageScrollPosition(scrollPosition)
  }

  leavePlayerFullscreen () {
    if (!this.fullscreenActive) return
    const scrollPosition = this.captureMessageScrollPosition()
    this.fullscreenActive = false
    this.playerElement?.classList.remove('xxivchat-player--chat-visible')
    this.playerElement?.classList.remove('xxivchat-player--chat-hidden')
    this.container.classList.remove('xxivchat--player-fullscreen')
    this.container.removeAttribute('aria-hidden')
    this.container.inert = false
    this.container.classList.toggle('xxivchat--collapsed', this.preFullscreenCollapsed)
    this.updateCollapseButton(this.preFullscreenCollapsed)
    this.applyPresentation()
    if (!this.preFullscreenCollapsed) this.restoreMessageScrollPosition(scrollPosition)
    this.updatePlayerChatButton()
  }

  bindFrameLayout () {
    this.frameLayoutHandler = event => {
      if (event.source !== window.parent || event.data?.type !== 'xxivchat:host-layout') return
      this.frameHost = event.origin
      this.frameWidth = Math.max(240, Math.min(4096, Number(event.data.width) || 240))
      this.fullscreenActive = event.data.fullscreen === true
      this.applyPresentation()
    }
    window.addEventListener('message', this.frameLayoutHandler)
    window.parent.postMessage({ type: 'xxivchat:layout-ready' }, '*')
  }

  togglePresentation () {
    if (!this.playerElement && !this.frameHost) return
    const scrollPosition = this.captureMessageScrollPosition()
    const nextPresentation = this.currentPresentation() === 'overlay' ? 'sidebar' : 'overlay'
    if (this.fullscreenActive) this.fullscreenPresentation = nextPresentation
    else this.windowedPresentation = nextPresentation
    savePresentation(this.fullscreenActive, nextPresentation)
    this.applyPresentation()
    this.restoreMessageScrollPosition(scrollPosition)
    this.updateMessageClamp()
  }

  applyPresentation () {
    if (this.frameHost) {
      const overlay = this.currentPresentation() === 'overlay'
      const root = this.container.parentElement
      root.classList.toggle('video-js', overlay)
      document.body.classList.toggle('xxivchat-framed-overlay', overlay)
      this.container.classList.toggle('xxivchat--player-overlay', overlay)
      this.presentationButton.hidden = false
      this.presentationButton.title = overlay ? window.plamenuText("chat-use-sidebar-chat") : window.plamenuText("chat-overlay-chat-on-video")
      this.presentationButton.setAttribute('aria-label', this.presentationButton.title)
      this.presentationButton.setAttribute('aria-pressed', String(overlay))
      window.parent.postMessage({ type: 'xxivchat:presentation', overlay, width: this.panelWidth }, this.frameHost)
      return
    }
    if (!this.playerElement) {
      if (this.presentationButton) this.presentationButton.hidden = true
      return
    }
    const overlay = this.currentPresentation() === 'overlay'
    this.container.classList.toggle('xxivchat--player-overlay', overlay)
    this.playerElement?.classList.toggle('xxivchat-player--chat-overlay', overlay)
    if (overlay || this.fullscreenActive) {
      if (this.container.parentElement !== this.playerElement) this.playerElement.append(this.container)
      this.updatePlayerControlInset()
    } else if (this.placeholder?.isConnected && this.container.parentElement !== this.placeholder) {
      this.placeholder.append(this.container)
    }
    this.applyPanelWidth()
    if (!this.presentationButton) return
    this.presentationButton.hidden = false
    const label = this.fullscreenActive
      ? (overlay ? window.plamenuText("chat-use-fullscreen-sidebar-chat") : window.plamenuText("chat-overlay-chat-in-fullscreen"))
      : (overlay ? window.plamenuText("chat-use-normal-chat-layout") : window.plamenuText("chat-overlay-chat-on-video"))
    this.presentationButton.ariaLabel = label
    this.presentationButton.title = label
    this.presentationButton.setAttribute('aria-pressed', String(overlay))
    this.presentationButton.classList.toggle('xxivchat__presentation-button--active', overlay)
  }

  currentPresentation () {
    return this.fullscreenActive ? this.fullscreenPresentation : this.windowedPresentation
  }

  setFullscreenChatVisible (visible) {
    if (!this.fullscreenActive || !this.playerElement) return
    this.fullscreenChatVisible = Boolean(visible)
    this.preFullscreenCollapsed = !this.fullscreenChatVisible
    this.playerElement.classList.toggle('xxivchat-player--chat-visible', this.fullscreenChatVisible)
    this.playerElement.classList.toggle('xxivchat-player--chat-hidden', !this.fullscreenChatVisible)
    this.container.setAttribute('aria-hidden', String(!this.fullscreenChatVisible))
    this.container.inert = !this.fullscreenChatVisible
    this.closeActionMenu()
    this.closePanels()
    this.updatePlayerChatButton()
    if (this.fullscreenChatVisible) {
      this.updateMessageClamp()
      clearTimeout(this.clampResizeTimer)
      this.clampResizeTimer = window.setTimeout(() => this.updateMessageClamp(), 200)
      if (this.stickToBottom) this.scheduleScrollToBottom()
    }
  }

  updatePlayerChatButton () {
    if (!this.playerChatButton) return
    const visible = this.fullscreenActive
      ? this.fullscreenChatVisible
      : !this.container.classList.contains('xxivchat--collapsed')
    const label = visible ? window.plamenuText("chat-hide-chat") : window.plamenuText("chat-show-chat")
    this.playerChatButton.ariaLabel = label
    this.playerChatButton.title = label
    this.playerChatButton.setAttribute('aria-pressed', String(visible))
    this.playerChatButton.classList.toggle('vjs-xxivchat-control--active', visible)
  }

  async connect ({ viewerOnly = false } = {}) {
    clearTimeout(this.reconnectTimer)
    this.reconnectTimer = null
    clearTimeout(this.connectionWatchdogTimer)
    clearTimeout(this.connectionHealthTimer)
    clearTimeout(this.resumeProbeTimer)
    const attempt = ++this.connectionAttempt
    this.viewerOnly = viewerOnly
    this.connectionReady = false
    this.pendingSocketPayloads = []
    this.status.textContent = window.plamenuText("chat-connecting")
    const guest = viewerOnly ? null : loadGuest()
    this.connectionAbortController?.abort()
    const abortController = new AbortController()
    this.connectionAbortController = abortController
    const requestTimeout = window.setTimeout(() => abortController.abort(), CONNECTION_TIMEOUT_MS)
    let result
    try {
      result = await this.api(this.roomAuthPath('tickets'), {
        method: 'POST',
        signal: abortController.signal,
        body: {
          videoUuid: this.video.uuid,
          viewerOnly,
          guestToken: guest?.token,
          frameSession: !viewerOnly && !guest ? this.frameSession : undefined,
          handoff: !viewerOnly && !guest && !this.frameSession && this.room.fediverse?.enabled && this.mode === 'standalone' ? await parentIdentity() : undefined,
          guestName: guest?.name
        }
      })
    } catch (error) {
      if (this.destroyed || attempt !== this.connectionAttempt) return
      if (abortController.signal.aborted) throw new Error(window.plamenuText("chat-connection-attempt-timed-out"))
      throw error
    } finally {
      window.clearTimeout(requestTimeout)
      if (this.connectionAbortController === abortController) {
        this.connectionAbortController = null
      }
    }
    if (this.destroyed || attempt !== this.connectionAttempt) return
    if (typeof result?.websocketPath !== 'string' || !result.websocketPath) {
      throw new Error(window.plamenuText("chat-the-chat-service-is-not-ready-yet"))
    }

    const websocketUrl = new URL(result.websocketPath, window.location.origin)
    websocketUrl.protocol = websocketUrl.protocol === 'https:' ? 'wss:' : 'ws:'
    const previous = this.socket
    this.socket = null
    if (previous && previous.readyState < WebSocket.CLOSING) previous.close(1000, 'Reconnecting')
    const socket = new WebSocket(websocketUrl)
    this.socket = socket
    socket.addEventListener('message', event => this.onSocketMessage(event, socket))
    socket.addEventListener('close', event => this.onClose(event))
    socket.addEventListener('error', () => {
      if (socket === this.socket) this.status.textContent = window.plamenuText("chat-connection-error")
    })
    this.connectionWatchdogTimer = window.setTimeout(() => {
      if (this.destroyed || socket !== this.socket || this.connectionReady) return
      this.socket = null
      socket.close()
      this.handleConnectionFailure(new Error(window.plamenuText("chat-the-chat-connection-timed-out")))
    }, CONNECTION_TIMEOUT_MS)
  }

  async replaceConnection ({ viewerOnly = false } = {}) {
    this.stopCurrentConnection('Identity changed')
    this.self = null
    this.messages.clear()
    this.messagesElement.replaceChildren()
    this.jumpLatestButton.hidden = true
    this.stickToBottom = true
    await this.connect({ viewerOnly })
  }

  onSocketMessage (event, socket) {
    if (socket !== this.socket) return
    let payload
    try { payload = JSON.parse(event.data) } catch { return }

    if (payload.type !== 'ready' && !this.connectionReady) {
      this.pendingSocketPayloads.push(payload)
      return
    }

    if (payload.type === 'ready') {
      clearTimeout(this.connectionWatchdogTimer)
      clearTimeout(this.resumeProbeTimer)
      this.connectionWatchdogTimer = null
      this.resumeProbeTimer = null
      this.reconnectFailures = 0
      this.reconnectNoticeShown = false
      this.self = payload.self
      this.users = payload.users || []
      this.currentSettings = payload.settings
      this.cancelMessageEdit()
      this.messages.clear()
      this.messagesElement.replaceChildren()
      this.loadingHistory = true
      this.stickToBottom = true
      for (const message of payload.history) this.appendMessage(message)
      if (!this.overlay) {
        this.renderBottom()
        this.updateIdentityUI()
        this.updatePresence(payload.online, this.users)
      }
      this.loadingHistory = false
      this.connectionReady = true
      this.scheduleConnectionHealthCheck()
      const pending = this.pendingSocketPayloads
      this.pendingSocketPayloads = []
      for (const queuedPayload of pending) this.onSocketPayload(queuedPayload)
      this.scheduleScrollToBottom()
      if (this.pendingNotice) {
        this.showError(this.pendingNotice)
        this.pendingNotice = ''
      }
      return
    }
    return this.onSocketPayload(payload)
  }

  onSocketPayload (payload) {
    if (payload.type === 'pong') {
      clearTimeout(this.resumeProbeTimer)
      this.resumeProbeTimer = null
      this.scheduleConnectionHealthCheck()
      return
    }
    if (payload.type === 'chat' || payload.type === 'system') return this.appendMessage(payload.message)
    if (payload.type === 'presence') return this.updatePresence(payload.online, payload.users || [])
    if (payload.type === 'message_deleted') return this.removeMessage(payload.messageId)
    if (payload.type === 'message_edited') return this.updateMessage(payload.message)
    if (payload.type === 'role') return this.updateRole(payload.subjectKey, payload.role)
    if (payload.type === 'self') {
      this.self = payload.self
      this.updateIdentityUI()
      this.renderBottom()
      return
    }
    if (payload.type === 'settings') {
      this.currentSettings = payload.settings
      this.applySettings(payload.settings)
      if (this.self?.kind === 'viewer') this.renderBottom()
      return
    }
    if (payload.type === 'moderation_state') {
      if (this.moderationPanelRequested || this.moderationPanel?.isConnected) this.renderModerationState(payload)
      return
    }
    if (payload.type === 'access_revoked') this.pendingNotice = payload.message
    if (payload.type === 'error') this.showError(payload.message)
  }

  updateIdentityUI () {
    if (this.overlay) return
    setDisplayName(this.status, this.self.kind === 'viewer' ? '' : this.self.displayName, this.self.nameEmojis)
    this.roleMark.replaceChildren()
    if (this.self.role === 'admin' || this.self.role === 'moderator') {
      this.roleMark.className = `xxivchat__role-mark xxivchat__role-mark--${this.self.role}`
      this.roleMark.title = this.self.role === 'admin' ? window.plamenuText("chat-channel-owner") : window.plamenuText("chat-moderator")
      this.roleMark.append(this.icon(this.self.role === 'admin' ? 'camera' : 'shield'))
      this.roleMark.hidden = false
    } else {
      this.roleMark.hidden = true
    }
    this.moderationButton.hidden = !this.canModerate()
    this.signOutButton.hidden = !['guest', 'fediverse'].includes(this.self.kind)
    for (const entry of this.messages.values()) this.updateMessageMention(entry)
  }

  updatePresence (online, users) {
    this.users = users
    if (this.overlay) return
    this.onlineCount.textContent = String(online)
    const usersLabel = window.plamenuText("chat-show-users-in-chat-signed-in-count", { count: online })
    this.usersButton.ariaLabel = usersLabel
    this.usersButton.title = usersLabel
    if (this.mentionAutocomplete && this.messageInput?.isConnected) {
      this.updateMentionAutocomplete(this.mentionAutocomplete.composer, this.messageInput)
    }
    if (this.usersPanel?.isConnected) this.renderUsersPanel()
  }

  renderBottom () {
    if (this.overlay) return
    this.closeMentionAutocomplete()
    this.composer?.remove()
    this.composer = this.self?.kind === 'viewer' ? this.renderLoginComposer() : this.renderMessageComposer()
    this.content.append(this.composer)
    this.applySettings(this.currentSettings)
    if (this.stickToBottom) this.scheduleScrollToBottom()
  }

  renderMessageComposer () {
    const input = element('textarea', {
      className: 'xxivchat__input',
      placeholder: window.plamenuText("chat-write-a-message"),
      maxLength: MAX_MESSAGE_LENGTH,
      rows: 1
    })
    const submit = () => {
      const body = normalizeMessageInput(input.value)
      if (!body || this.socket?.readyState !== WebSocket.OPEN) return
      if (messageLineCount(body) > MAX_MESSAGE_LINES) {
        this.showError(window.plamenuText("chat-messages-are-limited-to-count-lines", { count: MAX_MESSAGE_LINES }))
        input.focus()
        return
      }
      this.closeMentionAutocomplete()
      this.send({ type: 'chat', body })
      composer.querySelector('.xxivchat__emoji-picker')?.remove()
      input.value = ''
      input.focus()
    }
    input.addEventListener('keydown', event => {
      if (this.handleMentionAutocompleteKeydown(event)) return
      if (this.handleLatestMessageEditKeydown(event, input)) return
      if (event.key === 'Enter' && !event.shiftKey) {
        event.preventDefault()
        submit()
      }
    })
    input.addEventListener('input', () => this.updateMentionAutocomplete(composer, input))
    input.addEventListener('click', () => this.updateMentionAutocomplete(composer, input))
    input.addEventListener('select', () => this.updateMentionAutocomplete(composer, input))
    input.addEventListener('keyup', event => {
      if (['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) this.updateMentionAutocomplete(composer, input)
    })
    input.addEventListener('blur', () => {
      window.setTimeout(() => {
        if (!this.mentionAutocomplete?.menu.contains(document.activeElement)) this.closeMentionAutocomplete()
      }, 0)
    })
    input.setAttribute('aria-autocomplete', 'list')
    input.setAttribute('aria-expanded', 'false')
    this.messageInput = input
    const emoji = button('', window.plamenuText("chat-choose-emoji"), () => this.toggleEmojiPicker(composer, input))
    emoji.className = 'xxivchat__icon-button xxivchat__emoji-button'
    emoji.append(this.icon('smile'))
    const send = button(window.plamenuText("chat-send"), window.plamenuText("chat-send-message"), submit)
    send.className = 'xxivchat__send'
    const resize = button('', window.plamenuText("chat-resize-message-composer"), event => event.preventDefault())
    resize.className = 'xxivchat__composer-resize'
    resize.setAttribute('aria-orientation', 'horizontal')
    resize.setAttribute('role', 'separator')
    const composer = element('div', { className: 'xxivchat__composer' }, [resize, input, emoji, send])
    this.setComposerHeight(composer, loadComposerHeight())
    resize.addEventListener('pointerdown', event => this.startComposerResize(event, composer))
    resize.addEventListener('keydown', event => {
      if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return
      event.preventDefault()
      const change = event.key === 'ArrowUp' ? 8 : -8
      this.setComposerHeight(composer, composer.getBoundingClientRect().height + change, true)
    })
    return composer
  }

  async toggleEmojiPicker (composer, input) {
    this.closeMentionAutocomplete()
    const existing = composer.querySelector('.xxivchat__emoji-picker')
    if (existing) {
      existing.remove()
      return
    }
    const shell = element('div', {
      className: 'xxivchat__emoji-picker',
      ariaLive: 'polite',
      textContent: window.plamenuText("chat-loading-emoji")
    })
    const availableHeight = composer.getBoundingClientRect().top - this.container.getBoundingClientRect().top - 8
    shell.style.height = `${Math.min(430, Math.max(0, availableHeight))}px`
    composer.append(shell)
    try {
      const module = await import(`${this.assetBase}/emoji-picker/picker.js`)
      if (!shell.isConnected) return
      const russian = document.documentElement.lang === 'ru'
      const i18n = russian ? (await import(`${this.assetBase}/emoji-picker/ru.js`)).default : undefined
      const picker = new module.default({
        dataSource: `${this.assetBase}/emoji-picker/${russian ? 'data-ru' : 'data'}.json`,
        locale: russian ? 'ru' : 'en',
        ...(i18n && { i18n })
      })
      picker.className = 'xxivchat__emoji-picker-element'
      this.configureEmojiPicker(picker)
      picker.addEventListener('emoji-click', event => this.insertComposerText(input, event.detail.unicode))
      shell.replaceChildren(picker)
    } catch (error) {
      console.error('[XXIV Chat] Could not load emoji picker.', error)
      shell.textContent = window.plamenuText("chat-could-not-load-emoji")
    }
  }

  configureEmojiPicker (picker) {
    if (!picker.shadowRoot) return
    picker.shadowRoot.addEventListener('wheel', event => {
      const nav = event.composedPath().find(item => item?.classList?.contains('nav'))
      if (!nav || nav.scrollWidth <= nav.clientWidth || Math.abs(event.deltaX) >= Math.abs(event.deltaY)) return
      nav.scrollLeft += event.deltaY
      event.preventDefault()
    }, { passive: false })
  }

  insertComposerText (input, text) {
    const start = input.selectionStart ?? input.value.length
    const end = input.selectionEnd ?? start
    input.setRangeText(text, start, end, 'end')
    input.focus()
  }

  updateMentionAutocomplete (composer, input) {
    if (!composer?.isConnected || !input?.isConnected || this.self?.kind === 'viewer') return this.closeMentionAutocomplete()
    const context = mentionContextAtCaret(input.value, input.selectionStart, input.selectionEnd)
    const matches = context ? mentionCandidates(this.mentionableUsers(), context.query) : []
    if (!context || !matches.length) return this.closeMentionAutocomplete()

    const selectedKey = this.mentionAutocomplete?.matches[this.mentionAutocomplete.index]?.subjectKey
    this.closeActionMenu()
    composer.querySelector('.xxivchat__emoji-picker')?.remove()
    this.closeMentionAutocomplete()

    const menuId = `xxivchat-mention-options-${++this.popupSequence}`
    const menu = element('div', {
      className: 'xxivchat__mention-autocomplete',
      id: menuId,
      role: 'listbox',
      ariaLabel: window.plamenuText("chat-mention-suggestions")
    })
    const options = matches.map((user, index) => {
      const option = button('', window.plamenuText("chat-mention-displayname", { displayName: user.displayName }), () => this.selectMentionAutocomplete(index))
      setDisplayName(option, user.displayName, user.nameEmojis)
      option.className = 'xxivchat__mention-option'
      option.id = `${menuId}-${index}`
      option.setAttribute('role', 'option')
      option.setAttribute('aria-selected', 'false')
      option.addEventListener('pointerdown', event => event.preventDefault())
      option.addEventListener('mouseenter', () => this.setMentionAutocompleteIndex(index))
      menu.append(option)
      return option
    })
    composer.append(menu)
    this.mentionAutocomplete = {
      composer,
      context,
      index: Math.max(0, matches.findIndex(user => user.subjectKey === selectedKey)),
      input,
      matches,
      menu,
      options
    }
    input.setAttribute('aria-controls', menuId)
    input.setAttribute('aria-expanded', 'true')
    this.positionMentionAutocomplete()
    this.setMentionAutocompleteIndex(this.mentionAutocomplete.index)
  }

  positionMentionAutocomplete () {
    const state = this.mentionAutocomplete
    if (!state?.menu.isConnected) return
    const containerRect = this.container.getBoundingClientRect()
    const composerRect = state.composer.getBoundingClientRect()
    const availableHeight = Math.max(40, composerRect.top - containerRect.top - 6)
    state.menu.style.maxHeight = `${Math.min(240, availableHeight)}px`
  }

  setMentionAutocompleteIndex (requestedIndex) {
    const state = this.mentionAutocomplete
    if (!state?.options.length) return
    state.index = (requestedIndex + state.options.length) % state.options.length
    state.options.forEach((option, index) => option.setAttribute('aria-selected', String(index === state.index)))
    const active = state.options[state.index]
    state.input.setAttribute('aria-activedescendant', active.id)
    active.scrollIntoView({ block: 'nearest' })
  }

  handleMentionAutocompleteKeydown (event) {
    const state = this.mentionAutocomplete
    if (!state?.menu.isConnected) return false
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault()
      this.setMentionAutocompleteIndex(state.index + (event.key === 'ArrowDown' ? 1 : -1))
      return true
    }
    if (event.key === 'Enter' || event.key === 'Tab') {
      event.preventDefault()
      this.selectMentionAutocomplete(state.index)
      return true
    }
    if (event.key === 'Escape') {
      event.preventDefault()
      this.closeMentionAutocomplete()
      return true
    }
    return false
  }

  selectMentionAutocomplete (index) {
    const state = this.mentionAutocomplete
    const user = state?.matches[index]
    if (!state || !user) return
    const before = state.input.value.slice(0, state.context.start)
    const after = state.input.value.slice(state.context.end)
    const mention = `@${user.displayName}`
    const suffix = !after || !/^[\s.,!?;:)\]}]/u.test(after) ? ' ' : ''
    state.input.value = `${before}${mention}${suffix}${after}`
    const caret = before.length + mention.length + suffix.length
    const input = state.input
    this.closeMentionAutocomplete()
    input.focus()
    input.setSelectionRange(caret, caret)
  }

  closeMentionAutocomplete () {
    const state = this.mentionAutocomplete
    if (!state) return
    state.menu.remove()
    state.input.setAttribute('aria-expanded', 'false')
    state.input.removeAttribute('aria-controls')
    state.input.removeAttribute('aria-activedescendant')
    this.mentionAutocomplete = null
  }

  mentionableUsers () {
    const candidates = []
    const seen = new Set()
    const add = target => {
      const user = normalizeProfile(target)
      const displayName = String(user.displayName || '').trim()
      if (!displayName) return
      const identityKey = user.subjectKey || `name:${normalizeMentionSearch(displayName)}`
      if (seen.has(identityKey)) return
      seen.add(identityKey)
      candidates.push({ ...user, displayName })
    }

    for (const user of this.users || []) add(user)
    for (const entry of [...this.messages.values()].reverse()) {
      if (!entry.system) add(entry.message)
    }
    return candidates
  }

  setComposerHeight (composer, requestedHeight, persist = false) {
    const available = this.content?.clientHeight || 400
    const height = Math.round(Math.min(Math.max(80, available * 0.65), Math.max(DEFAULT_COMPOSER_HEIGHT, Number(requestedHeight) || DEFAULT_COMPOSER_HEIGHT)))
    composer.style.height = `${height}px`
    if (this.mentionAutocomplete?.composer === composer) this.positionMentionAutocomplete()
    if (persist) saveComposerHeight(height)
    if (this.stickToBottom) this.scheduleScrollToBottom()
  }

  startComposerResize (event, composer) {
    if (event.button !== 0) return
    const handle = event.currentTarget
    const pointerId = event.pointerId
    const touch = event.pointerType === 'touch'
    const startX = event.clientX
    const startY = event.clientY
    const startHeight = composer.getBoundingClientRect().height
    let active = !touch
    if (active) {
      event.preventDefault()
      composer.classList.add('xxivchat__composer--resizing')
    }
    const move = nextEvent => {
      if (nextEvent.pointerId !== pointerId) return
      const deltaX = startX - nextEvent.clientX
      const deltaY = startY - nextEvent.clientY
      if (!active) {
        if (Math.abs(deltaY) < 12 || Math.abs(deltaY) <= Math.abs(deltaX)) return
        active = true
        composer.classList.add('xxivchat__composer--resizing')
      }
      nextEvent.preventDefault()
      this.setComposerHeight(composer, startHeight + deltaY)
    }
    const stop = nextEvent => {
      if (nextEvent.pointerId !== pointerId) return
      handle.removeEventListener('pointermove', move)
      handle.removeEventListener('pointerup', stop)
      handle.removeEventListener('pointercancel', stop)
      composer.classList.remove('xxivchat__composer--resizing')
      if (active) saveComposerHeight(composer.getBoundingClientRect().height)
      try { handle.releasePointerCapture(pointerId) } catch {}
    }
    handle.addEventListener('pointermove', move)
    handle.addEventListener('pointerup', stop)
    handle.addEventListener('pointercancel', stop)
    try { handle.setPointerCapture(pointerId) } catch {}
  }

  renderLoginComposer () {
    const settings = this.currentSettings || { accessMode: 'all' }
    const login = element('div', { className: 'xxivchat__login-composer' })
    const error = element('div', { className: 'xxivchat__error' })

    if (settings.accessMode === 'all') {
      const name = element('input', {
        className: 'xxivchat__name',
        placeholder: window.plamenuText("chat-guest-name"),
        maxLength: 32,
        value: loadLastGuestName()
      })
      const join = button(window.plamenuText("chat-join-as-guest"), window.plamenuText("chat-join-as-guest"), async () => {
        join.disabled = true
        error.textContent = ''
        try {
          const guest = await this.api('/api/guest', { method: 'POST', body: { displayName: name.value } })
          saveGuest({ token: guest.token, name: guest.identity.displayName })
          saveLastGuestName(guest.identity.displayName)
          await this.replaceConnection()
        } catch (cause) {
          error.textContent = cause.message
          join.disabled = false
        }
      })
      name.addEventListener('keydown', event => { if (event.key === 'Enter') join.click() })
      login.append(element('div', { className: 'xxivchat__login-row' }, [name, join]))
    }

    if (settings.accessMode !== 'peertube_only' && this.room.fediverse.enabled) {
      const instance = element('input', {
        className: 'xxivchat__instance',
        placeholder: window.plamenuText("chat-fediverse-instance"),
        inputMode: 'url',
        value: loadLastFediverseInstance()
      })
      const signIn = button('', window.plamenuText("chat-sign-in-with-fediverse"), () => this.openFediverseLogin(instance.value, error))
      signIn.className = 'xxivchat__provider-button'
      signIn.append(this.icon('fediverse'), element('span', { textContent: window.plamenuText("chat-fediverse") }))
      instance.addEventListener('keydown', event => { if (event.key === 'Enter') signIn.click() })
      login.append(element('div', { className: 'xxivchat__login-row' }, [instance, signIn]))
    }

    login.append(error)
    return login
  }

  openFediverseLogin (instanceValue, errorElement) {
    const value = instanceValue.trim()
    if (!value) {
      errorElement.textContent = window.plamenuText("chat-enter-your-fediverse-instance-address")
      return
    }
    let instance
    try {
      instance = new URL(/^https?:\/\//i.test(value) ? value : `https://${value}`)
      if (instance.protocol !== 'https:' || instance.username || instance.password) throw new Error()
    } catch {
      errorElement.textContent = window.plamenuText("chat-enter-a-valid-https-fediverse-instance")
      return
    }

    const loginUrl = new URL(this.room.fediverse.loginUrl, window.location.origin)
    saveLastFediverseInstance(instance.host)
    loginUrl.searchParams.set('instance', instance.origin)
    const popup = window.open(loginUrl, 'xxivchat-fediverse', 'popup,width=620,height=720')
    if (!popup) {
      errorElement.textContent = window.plamenuText("chat-the-login-popup-was-blocked")
      return
    }
    const onMessage = event => {
      if (event.source !== popup || event.origin !== window.location.origin || event.data?.type !== 'xxivchat:oauth-complete') return
      window.removeEventListener('message', onMessage)
      if (!event.data.ok) {
        errorElement.textContent = event.data.message || window.plamenuText("chat-fediverse-login-failed")
        return
      }
      this.frameSession = event.data.frameSession
      this.replaceConnection().catch(error => { errorElement.textContent = error.message })
    }
    window.addEventListener('message', onMessage)
  }

  appendMessage (message) {
    if (!message?.id || this.messages.has(String(message.id))) return
    const shouldStick = this.loadingHistory || this.stickToBottom || this.isNearBottom()
    if (message.messageType === 'system') return this.appendSystemMessage(message, shouldStick)
    const item = element('li', { className: 'xxivchat__message' })
    item.dataset.messageId = String(message.id)
    item.dataset.authorKey = message.authorKey
    item.dataset.authorRole = message.authorRole

    const name = this.overlay
      ? element('span')
      : button('', window.plamenuText("chat-view-authorname-s-profile", { authorName: message.authorName }), () => this.renderProfilePanel(message))
    Object.assign(name, {
      className: 'xxivchat__author',
      title: this.overlay ? '' : window.plamenuText("chat-view-authorname-s-profile", { authorName: message.authorName })
    })
    const ircPrefix = element('span', {
      className: 'xxivchat__irc-name-decoration',
      textContent: `<${ircRolePrefix(message.authorRole)}`
    })
    const ircSuffix = element('span', {
      className: 'xxivchat__irc-name-decoration xxivchat__irc-name-suffix',
      textContent: '> '
    })
    const authorName = element('span', { className: 'xxivchat__author-name' })
    setDisplayName(authorName, message.authorName, message.authorNameEmojis)
    name.append(ircPrefix, authorName, ircSuffix)
    const header = element('div', { className: 'xxivchat__message-head' })
    item.append(this.avatar(message.avatarUrl, message.authorName))
    header.classList.add('xxivchat__message-head--avatar')
    const role = this.roleIcon(message.authorRole)
    const time = element('time', {
      className: 'xxivchat__time',
      dateTime: message.createdAt,
      textContent: this.formatTime(message.createdAt),
      hidden: !this.preferences.showTime
    })
    const edited = element('span', {
      className: 'xxivchat__edited',
      textContent: '(edited) ',
      title: window.plamenuText("chat-edited-message"),
      hidden: !message.editedAt
    })
    header.append(time, name, role, edited)
    const body = element('div', { className: 'xxivchat__body' })
    this.renderMessageBody(body, message)
    let entry
    const expandButton = this.overlay
      ? null
      : button(window.plamenuText("chat-show-more"), window.plamenuText("chat-show-full-message"), () => {
          entry.expanded = !entry.expanded
          this.updateMessageClamp(entry)
          if (this.stickToBottom) this.scheduleScrollToBottom()
        })
    if (expandButton) {
      expandButton.className = 'xxivchat__message-expand'
      expandButton.hidden = true
    }
    const messageContent = element('div', { className: 'xxivchat__message-content' }, [header, body])
    item.append(messageContent)
    if (expandButton) item.append(expandButton)
    if (!this.overlay) item.append(this.actionMenuButton(item, message, true))
    entry = { item, message, role, time, ircPrefix, body, edited, messageContent, expandButton, expanded: false }
    this.updateMessageMention(entry)
    this.messages.set(String(message.id), entry)
    this.insertMessageItem(item, message)
    this.updateMessageClamp(entry)
    if (this.mentionAutocomplete && !this.loadingHistory) {
      this.updateMentionAutocomplete(this.mentionAutocomplete.composer, this.messageInput)
    }
    if (this.loadingHistory) return
    if (shouldStick) this.scheduleScrollToBottom()
    else this.jumpLatestButton.hidden = false
  }

  appendSystemMessage (message, shouldStick) {
    const item = element('li', {
      className: 'xxivchat__system-message',
      textContent: message.body,
      hidden: !this.preferences.showSystemMessages
    })
    item.dataset.messageId = String(message.id)
    const entry = { item, message, system: true }
    this.messages.set(String(message.id), entry)
    this.insertMessageItem(item, message)
    if (this.loadingHistory || item.hidden) return
    if (shouldStick) this.scheduleScrollToBottom()
    else this.jumpLatestButton.hidden = false
  }

  updateMessageClamp (entry) {
    if (entry?.body) this.pendingClampEntries.add(entry)
    else for (const candidate of this.messages.values()) if (candidate.body) this.pendingClampEntries.add(candidate)
    this.scheduleMessageClampPass()
  }

  scheduleMessageClampPass () {
    if (this.clampFrame !== null || !this.pendingClampEntries.size) return
    this.clampFrame = window.requestAnimationFrame(() => this.prepareMessageClampPass())
  }

  prepareMessageClampPass () {
    const entries = [...this.pendingClampEntries]
    this.pendingClampEntries.clear()
    const irc = this.preferences.avatarMode === 'irc'
    const alwaysExpand = this.preferences.expandTallMessages
    const candidates = []

    for (const entry of entries) {
      if (!entry.item.isConnected) continue
      const expanded = entry.expanded || alwaysExpand
      entry.body.classList.toggle('xxivchat__body--clamped', !irc && !expanded)
      entry.messageContent.classList.toggle('xxivchat__message-content--clamped', irc && !expanded)
      if (entry.expandButton) {
        entry.expandButton.textContent = entry.expanded ? window.plamenuText("chat-show-less") : window.plamenuText("chat-show-more")
        entry.expandButton.ariaLabel = entry.expanded ? window.plamenuText("chat-collapse-message") : window.plamenuText("chat-show-full-message")
        entry.expandButton.title = entry.expandButton.ariaLabel
        entry.expandButton.hidden = true
      }
      if (!expanded) candidates.push(entry)
    }

    this.clampFrame = window.requestAnimationFrame(() => {
      const stale = irc !== (this.preferences.avatarMode === 'irc') || alwaysExpand !== this.preferences.expandTallMessages
      const measurable = this.container.getBoundingClientRect().width >= MIN_PANEL_WIDTH && this.messagesElement.clientWidth >= MIN_PANEL_WIDTH
      if (!measurable) {
        this.clampFrame = null
        return
      }
      const connectedCandidates = stale ? [] : candidates.filter(entry => entry.item.isConnected)
      const sampleTarget = connectedCandidates.length
        ? (irc ? connectedCandidates[0].messageContent : connectedCandidates[0].body)
        : null
      const maximumHeight = sampleTarget
        ? Number.parseFloat(window.getComputedStyle(sampleTarget).maxHeight)
        : Number.NaN
      const measurements = connectedCandidates.map(entry => {
        const target = irc ? entry.messageContent : entry.body
        return [entry, Number.isFinite(maximumHeight) && target.scrollHeight > maximumHeight + 1]
      })

      if (stale) {
        for (const entry of entries) this.pendingClampEntries.add(entry)
      } else {
        for (const [entry, overflowing] of measurements) {
          if (irc) entry.messageContent.classList.toggle('xxivchat__message-content--clamped', overflowing)
          else if (!overflowing) entry.body.classList.remove('xxivchat__body--clamped')
          if (entry.expandButton) entry.expandButton.hidden = !overflowing
        }
      }

      this.clampFrame = null
      if (this.stickToBottom) this.scheduleScrollToBottom()
      this.scheduleMessageClampPass()
    })
  }

  insertMessageItem (item, message) {
    let messageId
    try { messageId = BigInt(String(message.id)) } catch { messageId = null }
    const next = [...this.messagesElement.children].find(candidate => {
      if (messageId === null) return false
      try { return BigInt(candidate.dataset.messageId) > messageId } catch { return false }
    })
    this.messagesElement.insertBefore(item, next || null)
  }

  isNearBottom () {
    const element = this.messagesElement
    return element.scrollHeight - element.scrollTop - element.clientHeight <= SCROLL_BOTTOM_THRESHOLD
  }

  onMessageScroll () {
    if (this.loadingHistory) return
    if (this.isNearBottom()) {
      this.stickToBottom = true
      this.jumpLatestButton.hidden = true
      return
    }
    if (Date.now() > this.userScrollIntentUntil) return
    this.stickToBottom = false
    this.jumpLatestButton.hidden = false
  }

  markUserScrollIntent (duration = 600) {
    this.userScrollIntentUntil = Date.now() + duration
  }

  beginMessagePointerScroll (event) {
    this.messagePointerType = event?.pointerType || null
    this.userScrollIntentUntil = Number.POSITIVE_INFINITY
    window.addEventListener('pointerup', this.messagePointerEndHandler, { once: true })
    window.addEventListener('pointercancel', this.messagePointerEndHandler, { once: true })
  }

  endMessagePointerScroll (event) {
    const pointerType = event?.pointerType || this.messagePointerType
    this.markUserScrollIntent(pointerType === 'touch' ? 1500 : 200)
    this.messagePointerType = null
    window.removeEventListener('pointerup', this.messagePointerEndHandler)
    window.removeEventListener('pointercancel', this.messagePointerEndHandler)
  }

  onMessageScrollKey (event) {
    if (!['ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End', ' '].includes(event.key)) return
    this.markUserScrollIntent()
  }

  captureMessageScrollPosition () {
    if (!this.messagesElement) return { stickToBottom: true, bottomDistance: 0 }
    return {
      stickToBottom: this.stickToBottom,
      bottomDistance: Math.max(0, this.messagesElement.scrollHeight - this.messagesElement.scrollTop - this.messagesElement.clientHeight)
    }
  }

  restoreMessageScrollPosition ({ stickToBottom, bottomDistance }) {
    if (!this.messagesElement) return
    this.stickToBottom = stickToBottom
    this.jumpLatestButton.hidden = stickToBottom
    if (stickToBottom) {
      this.scheduleScrollToBottom()
      return
    }

    window.cancelAnimationFrame(this.scrollFrame)
    const restore = () => {
      if (this.stickToBottom) return
      this.messagesElement.scrollTop = Math.max(
        0,
        this.messagesElement.scrollHeight - this.messagesElement.clientHeight - bottomDistance
      )
      this.jumpLatestButton.hidden = false
    }
    restore()
    this.scrollFrame = window.requestAnimationFrame(() => {
      this.scrollFrame = window.requestAnimationFrame(restore)
    })
  }

  scheduleScrollToBottom () {
    if (!this.messagesElement) return
    window.cancelAnimationFrame(this.scrollFrame)
    this.scrollFrame = window.requestAnimationFrame(() => {
      this.scrollFrame = window.requestAnimationFrame(() => this.scrollToBottom())
    })
  }

  scrollToBottom () {
    this.messagesElement.scrollTop = Math.max(0, this.messagesElement.scrollHeight - this.messagesElement.clientHeight)
    this.stickToBottom = true
    this.jumpLatestButton.hidden = true
  }

  formatTime (value) {
    const formatted = new Date(value).toLocaleTimeString(document.documentElement.lang, {
      hour: '2-digit',
      minute: '2-digit',
      second: this.preferences.showSeconds ? '2-digit' : undefined,
      hour12: this.preferences.timeFormat === '12'
    })
    return this.preferences.avatarMode === 'irc' ? `[${formatted}] ` : formatted
  }

  actionMenuButton (item, target, allowDelete) {
    const displayName = target.authorName || target.displayName
    const menuButton = button('⋮', window.plamenuText("chat-actions-for-displayname", { displayName: displayName }), event => {
      event.stopPropagation()
      this.openActionMenu(menuButton, target, allowDelete)
    })
    menuButton.className = 'xxivchat__message-menu-button'
    if (!allowDelete) menuButton.classList.add('xxivchat__user-menu-button')
    return menuButton
  }

  openActionMenu (menuButton, target, allowDelete, allowMention = true) {
    this.closeActionMenu()
    this.closeMentionAutocomplete()
    const role = target.authorRole || target.role
    const subjectKey = target.authorKey || target.subjectKey
    const choices = []
    if (allowDelete && subjectKey === this.self?.subjectKey) choices.push([window.plamenuText("chat-edit-message"), 'edit', {}])
    if (allowMention) choices.push([window.plamenuText("chat-mention"), 'mention', {}])
    const canModerateOthers = this.canModerate() && subjectKey !== this.self.subjectKey
    if (canModerateOthers) {
      for (const minutes of this.currentSettings?.timeoutPresets || [1, 10, 60, 1440]) {
        choices.push([window.plamenuText("chat-timeout-duration", { duration: durationLabel(minutes) }), 'timeout', { timeoutMinutes: minutes }])
      }
      choices.push([window.plamenuText("chat-ban-from-channel"), 'ban', {}])
    }
    if (allowDelete && this.canDeleteMessage(target)) choices.push([window.plamenuText("chat-delete-message"), 'delete', {}])
    if (canModerateOthers && this.self.role === 'admin' && role !== 'admin') {
      choices.push([role === 'moderator' ? window.plamenuText("chat-remove-moderator") : window.plamenuText("chat-make-moderator"), role === 'moderator' ? 'demote' : 'promote', {}])
    }

    const menu = element('div', { className: 'xxivchat__message-menu', role: 'menu' })
    for (const [label, action, extra] of choices) {
      const actionButton = button(label, label, () => {
        if (action === 'mention') this.mentionUser(target)
        else if (action === 'edit') this.startMessageEdit(target)
        else this.moderate(action, target, extra)
        this.closeActionMenu()
      })
      actionButton.setAttribute('role', 'menuitem')
      menu.append(actionButton)
    }
    menu.style.visibility = 'hidden'
    this.container.append(menu)
    this.positionPopupWithinContainer(menu, menuButton)
    menu.style.visibility = ''
    this.actionMenu = menu
    this.outsideMenuHandler = event => {
      if (!menu.contains(event.target) && event.target !== menuButton) this.closeActionMenu()
    }
    window.setTimeout(() => document.addEventListener('click', this.outsideMenuHandler), 0)
  }

  positionPopupWithinContainer (popup, anchor) {
    const margin = 4
    const gap = 2
    const containerRect = this.container.getBoundingClientRect()
    const anchorRect = anchor.getBoundingClientRect()
    const maximumHeight = Math.max(40, containerRect.height - (margin * 2))
    popup.style.maxHeight = `${maximumHeight}px`
    popup.style.left = '0px'
    popup.style.top = '0px'

    let popupRect = popup.getBoundingClientRect()
    const spaceBelow = containerRect.bottom - anchorRect.bottom - gap - margin
    const spaceAbove = anchorRect.top - containerRect.top - gap - margin
    const openAbove = spaceBelow < popupRect.height && spaceAbove > spaceBelow
    if (popupRect.height > (openAbove ? spaceAbove : spaceBelow)) {
      popup.style.maxHeight = `${Math.max(40, openAbove ? spaceAbove : spaceBelow)}px`
      popupRect = popup.getBoundingClientRect()
    }

    const preferredLeft = anchorRect.right - containerRect.left - popupRect.width
    const maximumLeft = Math.max(margin, containerRect.width - popupRect.width - margin)
    const left = Math.min(Math.max(margin, preferredLeft), maximumLeft)
    const preferredTop = openAbove
      ? anchorRect.top - containerRect.top - popupRect.height - gap
      : anchorRect.bottom - containerRect.top + gap
    const maximumTop = Math.max(margin, containerRect.height - popupRect.height - margin)
    const top = Math.min(Math.max(margin, preferredTop), maximumTop)
    popup.style.left = `${Math.round(left)}px`
    popup.style.top = `${Math.round(top)}px`
  }

  mentionUser (target) {
    const input = this.messageInput
    if (!input?.isConnected || this.self?.kind === 'viewer') {
      this.showError(window.plamenuText("chat-join-the-chat-before-mentioning-someone"))
      return
    }
    const displayName = String(target.authorName || target.displayName || '').trim()
    if (!displayName) return
    const mention = `@${displayName}`
    const start = input.selectionStart ?? input.value.length
    const end = input.selectionEnd ?? start
    const before = input.value.slice(0, start)
    const after = input.value.slice(end)
    const prefix = before && !/\s$/.test(before) ? ' ' : ''
    const suffix = after && !/^\s/.test(after) ? ' ' : (after ? '' : ' ')
    input.value = `${before}${prefix}${mention}${suffix}${after}`
    const caret = before.length + prefix.length + mention.length + suffix.length
    input.focus()
    input.setSelectionRange(caret, caret)
  }

  updateMessageMention (entry) {
    entry.item.classList.toggle('xxivchat__message--mentioned', messageMentions(entry.message.body, this.self?.displayName))
  }

  latestOwnMessage () {
    const subjectKey = this.self?.subjectKey
    if (!subjectKey || !this.messagesElement) return null
    const items = [...this.messagesElement.children]
    for (let index = items.length - 1; index >= 0; index--) {
      const entry = this.messages.get(String(items[index].dataset.messageId))
      if (!entry?.system && entry.message.authorKey === subjectKey) return entry
    }
    return null
  }

  editLatestOwnMessage () {
    const entry = this.latestOwnMessage()
    if (!entry) return false
    if (this.messageEditor?.entry === entry) {
      this.messageEditor.input.focus()
      this.revealMessageEditor(this.messageEditor.editor)
      return true
    }
    this.startMessageEdit(entry.message)
    return true
  }

  handleLatestMessageEditKeydown (event, input) {
    if (event.key !== 'ArrowUp' || input.value !== '' ||
        event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || event.isComposing) return false
    if (!this.editLatestOwnMessage()) return false
    event.preventDefault()
    return true
  }

  startMessageEdit (message) {
    const entry = this.messages.get(String(message?.id))
    if (!entry || entry.system || message.authorKey !== this.self?.subjectKey) {
      this.showError(window.plamenuText("chat-you-can-only-edit-your-own-messages"))
      return
    }
    const targetWasOutsideViewport = !this.messageFullyVisible(entry.item)
    this.cancelMessageEdit()

    const input = element('textarea', {
      className: 'xxivchat__message-edit-input',
      ariaLabel: window.plamenuText("chat-edit-message"),
      maxLength: MAX_MESSAGE_LENGTH,
      rows: 2,
      value: entry.message.body
    })
    const save = button(window.plamenuText("chat-save"), window.plamenuText("chat-save-edited-message-ctrl-enter"), () => this.saveMessageEdit())
    const cancel = button(window.plamenuText("chat-cancel"), window.plamenuText("chat-cancel-message-editing"), () => this.cancelMessageEdit())
    const controls = element('div', { className: 'xxivchat__message-edit-actions' }, [save, cancel])
    const editor = element('div', { className: 'xxivchat__message-editor' }, [input, controls])
    entry.item.classList.add('xxivchat__message--editing')
    entry.item.append(editor)
    this.messageEditor = { entry, editor, input }
    if (targetWasOutsideViewport) {
      this.stickToBottom = false
      if (this.jumpLatestButton) this.jumpLatestButton.hidden = false
    }
    input.addEventListener('keydown', event => {
      if (event.key === 'Escape') {
        event.preventDefault()
        this.cancelMessageEdit()
      } else if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) {
        event.preventDefault()
        this.saveMessageEdit()
      }
    })
    input.focus({ preventScroll: true })
    input.setSelectionRange(input.value.length, input.value.length)
    window.requestAnimationFrame(() => {
      this.revealMessageEditor(editor)
      window.requestAnimationFrame(() => this.revealMessageEditor(editor))
    })
  }

  revealMessageEditor (editor) {
    if (this.messageEditor?.editor !== editor || !this.messagesElement) return
    const viewport = this.messagesElement.getBoundingClientRect()
    const bounds = editor.getBoundingClientRect()
    const margin = 4
    if (bounds.bottom > viewport.bottom - margin) {
      editor.scrollIntoView({ block: 'nearest', inline: 'nearest' })
    } else if (bounds.top < viewport.top + margin) {
      editor.scrollIntoView({ block: 'nearest', inline: 'nearest' })
    }
  }

  messageFullyVisible (item) {
    if (!item || !this.messagesElement) return false
    const viewport = this.messagesElement.getBoundingClientRect()
    const bounds = item.getBoundingClientRect()
    const margin = 4
    return bounds.top >= viewport.top + margin && bounds.bottom <= viewport.bottom - margin
  }

  saveMessageEdit () {
    const editor = this.messageEditor
    if (!editor) return
    const body = editor.input.value.trim()
    if (!body) {
      this.showError(window.plamenuText("chat-message-cannot-be-empty"))
      editor.input.focus()
      return
    }
    if (!this.send({ type: 'edit_message', messageId: editor.entry.message.id, body })) {
      this.showError(window.plamenuText("chat-chat-is-reconnecting-try-again-shortly"))
    }
  }

  cancelMessageEdit () {
    if (!this.messageEditor) return
    const { entry, editor } = this.messageEditor
    editor.remove()
    entry.item.classList.remove('xxivchat__message--editing')
    this.messageEditor = null
    if (!this.destroyed) this.updateMessageClamp(entry)
  }

  updateMessage (message) {
    const entry = this.messages.get(String(message?.id))
    if (!entry || entry.system || typeof message.body !== 'string') return
    const scrollPosition = this.captureMessageScrollPosition()
    entry.message.body = message.body
    entry.message.editedAt = message.editedAt
    this.renderMessageBody(entry.body, entry.message)
    entry.edited.hidden = !message.editedAt
    if (this.messageEditor?.entry === entry) this.cancelMessageEdit()
    this.updateMessageMention(entry)
    this.updateMessageClamp(entry)
    this.restoreMessageScrollPosition(scrollPosition)
  }

  closeActionMenu () {
    this.actionMenu?.remove()
    if (this.outsideMenuHandler) document.removeEventListener('click', this.outsideMenuHandler)
    this.actionMenu = null
    this.outsideMenuHandler = null
  }

  moderate (action, target, extra = {}) {
    this.send({
      type: 'moderate',
      action,
      messageId: target.id,
      subjectKey: target.authorKey || target.subjectKey,
      displayName: target.authorName || target.displayName,
      ...extra
    })
  }

  removeMessage (messageId) {
    const entry = this.messages.get(String(messageId))
    if (this.messageEditor?.entry === entry) this.cancelMessageEdit()
    entry?.item.remove()
    this.messages.delete(String(messageId))
    if (this.mentionAutocomplete && this.messageInput?.isConnected) {
      this.updateMentionAutocomplete(this.mentionAutocomplete.composer, this.messageInput)
    }
    if (this.stickToBottom) this.scheduleScrollToBottom()
  }

  updateRole (subjectKey, nextRole) {
    for (const entry of this.messages.values()) {
      if (entry.message.authorKey !== subjectKey) continue
      entry.message.authorRole = nextRole
      entry.item.dataset.authorRole = nextRole
      entry.ircPrefix.textContent = `<${ircRolePrefix(nextRole)}`
      this.renderMessageBody(entry.body, entry.message)
      const nextMark = this.roleIcon(nextRole)
      entry.role.replaceWith(nextMark)
      entry.role = nextMark
    }
    const user = this.users.find(user => user.subjectKey === subjectKey)
    if (user) user.role = nextRole
    if (this.usersPanel?.isConnected) this.renderUsersPanel()
  }

  toggleUsersPanel () {
    if (this.usersPanel?.isConnected) return this.closePanels()
    this.closePanels()
    this.renderUsersPanel()
  }

  toggleModerationPanel () {
    if (this.moderationPanel?.isConnected) return this.closePanels()
    this.closePanels()
    this.moderationPanelRequested = true
    this.send({ type: 'list_moderation' })
  }

  renderUsersPanel () {
    this.usersPanel?.remove()
    const panel = element('div', { className: 'xxivchat__panel xxivchat__users-panel' })
    const close = this.panelCloseButton(window.plamenuText("chat-close-user-list"))
    panel.append(element('div', { className: 'xxivchat__panel-head' }, [
      element('strong', { textContent: window.plamenuText("chat-in-chat-count", { count: this.users.length }) }), close
    ]))
    if (!this.users.length) panel.append(element('p', { className: 'xxivchat__quiet', textContent: window.plamenuText("chat-nobody-has-joined-yet") }))
    const groups = [
      [window.plamenuText("chat-moderation"), user => user.role === 'admin' || user.role === 'moderator'],
      [window.plamenuText("chat-signed-in"), user => user.role !== 'admin' && user.role !== 'moderator' && user.kind !== 'guest'],
      [window.plamenuText("chat-guests"), user => user.role !== 'admin' && user.role !== 'moderator' && user.kind === 'guest']
    ]
    for (const [label, belongs] of groups) {
      const users = this.users.filter(belongs)
      if (!users.length) continue
      panel.append(element('div', { className: 'xxivchat__user-group', textContent: label }))
      for (const user of users) {
        const row = element('div', { className: 'xxivchat__user-row' })
        row.append(this.avatar(user.avatarUrl, user.displayName))
        const name = button('', window.plamenuText("chat-view-displayname-s-profile", { displayName: user.displayName }), () => this.renderProfilePanel(user))
        name.className = 'xxivchat__user-name'
        setDisplayName(name, user.displayName, user.nameEmojis)
        row.append(name)
        if (user.kind === 'peertube') row.append(this.icon('plamenu'))
        if (user.kind === 'fediverse') row.append(this.instanceIcon(user.instance))
        row.append(this.roleIcon(user.role))
        row.append(this.actionMenuButton(row, user, false))
        panel.append(row)
      }
    }
    this.content.append(panel)
    this.usersPanel = panel
  }

  togglePreferencesPanel () {
    if (this.preferencesPanel?.isConnected) return this.closePanels()
    this.closePanels()
    const panel = element('div', { className: 'xxivchat__panel xxivchat__preferences' })
    const close = this.panelCloseButton(window.plamenuText("chat-close-display-settings"))
    panel.append(element('div', { className: 'xxivchat__panel-head' }, [
      element('strong', { textContent: window.plamenuText("chat-chat-display") }), close
    ]))
    const fontSize = select(FONT_SIZES.map(size => [String(size), `${size} px`]), String(this.preferences.fontSize))
    const showTime = checkbox(this.preferences.showTime)
    const timeFormat = select([
      ['12', window.plamenuText("chat-12-hour")],
      ['24', window.plamenuText("chat-24-hour")]
    ], this.preferences.timeFormat)
    const showSeconds = checkbox(this.preferences.showSeconds)
    const showSystemMessages = checkbox(this.preferences.showSystemMessages)
    const expandTallMessages = checkbox(this.preferences.expandTallMessages)
    const avatarMode = select([
      ['compact', window.plamenuText("chat-compact")],
      ['hidden', window.plamenuText("chat-hidden")],
      ['large', window.plamenuText("chat-large")],
      ['irc', 'IRC']
    ], this.preferences.avatarMode)
    const theme = select([
      ['plamenu', 'Plamenu'],
      ['contrast-dark', window.plamenuText("chat-contrast-dark")],
      ['contrast-light', window.plamenuText("chat-contrast-white")]
    ], this.preferences.theme)
    const overlayBackground = percentageRange(
      this.preferences.overlayBackgroundTransparency,
      0,
      100,
      window.plamenuText("chat-overlay-background-transparency")
    )
    const overlayForeground = percentageRange(
      this.preferences.overlayForegroundTransparency,
      0,
      MAX_OVERLAY_FOREGROUND_TRANSPARENCY,
      window.plamenuText("chat-overlay-foreground-transparency")
    )
    const updateTimeControls = () => {
      timeFormat.disabled = !showTime.checked
      showSeconds.disabled = !showTime.checked
    }
    updateTimeControls()
    fontSize.addEventListener('change', () => this.updatePreference('fontSize', Number(fontSize.value)))
    showTime.addEventListener('change', () => {
      this.updatePreference('showTime', showTime.checked)
      updateTimeControls()
    })
    timeFormat.addEventListener('change', () => this.updatePreference('timeFormat', timeFormat.value))
    showSeconds.addEventListener('change', () => this.updatePreference('showSeconds', showSeconds.checked))
    showSystemMessages.addEventListener('change', () => this.updatePreference('showSystemMessages', showSystemMessages.checked))
    expandTallMessages.addEventListener('change', () => this.updatePreference('expandTallMessages', expandTallMessages.checked))
    avatarMode.addEventListener('change', () => this.updatePreference('avatarMode', avatarMode.value))
    theme.addEventListener('change', () => this.updatePreference('theme', theme.value))
    const updateRangePreference = (range, key) => {
      const update = () => {
        range.output.textContent = `${range.input.value}%`
        this.updatePreference(key, Number(range.input.value))
      }
      range.input.addEventListener('input', update)
    }
    updateRangePreference(overlayBackground, 'overlayBackgroundTransparency')
    updateRangePreference(overlayForeground, 'overlayForegroundTransparency')
    panel.append(
      setting(window.plamenuText("chat-theme"), window.plamenuText("chat-chat-colors"), theme),
      setting(window.plamenuText("chat-overlay-background"), window.plamenuText("chat-0-is-opaque-100-is-clear"), overlayBackground.control),
      setting(window.plamenuText("chat-overlay-foreground"), window.plamenuText("chat-text-and-controls-limited-to-limit", { limit: MAX_OVERLAY_FOREGROUND_TRANSPARENCY }), overlayForeground.control),
      setting(window.plamenuText("chat-message-text"), window.plamenuText("chat-font-size"), fontSize),
      setting(window.plamenuText("chat-show-time"), window.plamenuText("chat-display-message-times"), showTime),
      setting(window.plamenuText("chat-time-format"), window.plamenuText("chat-12-hour-or-24-hour-clock"), timeFormat),
      setting(window.plamenuText("chat-show-seconds"), window.plamenuText("chat-include-seconds-in-times"), showSeconds),
      setting(window.plamenuText("chat-system-messages"), window.plamenuText("chat-show-joins-leaves-and-moderation"), showSystemMessages),
      setting(window.plamenuText("chat-tall-messages"), window.plamenuText("chat-always-expand-chatters-can-abuse-this-to-occupy-the-chat"), expandTallMessages),
      setting(window.plamenuText("chat-avatars"), window.plamenuText("chat-compact-hidden-large-or-irc"), avatarMode)
    )
    if (this.room.links?.chat && this.room.links?.overlay) {
      panel.append(
        element('h4', { className: 'xxivchat__settings-subheading', textContent: window.plamenuText("chat-chat-links") }),
        this.renderShareLink(
          window.plamenuText("chat-standalone-chat"),
          window.plamenuText("chat-open-or-embed-the-complete-chat"),
          this.room.links.chat
        ),
        this.renderShareLink(
          window.plamenuText("chat-stream-overlay"),
          window.plamenuText("chat-read-only-messages-for-obs-browser-sources"),
          this.room.links.overlay
        )
      )
    }
    this.content.append(panel)
    this.preferencesPanel = panel
  }

  renderShareLink (label, description, url) {
    const input = element('input', {
      className: 'xxivchat__share-url',
      type: 'url',
      readOnly: true,
      value: url,
      ariaLabel: window.plamenuText("chat-label-url", { label: label })
    })
    input.addEventListener('focus', () => input.select())
    const copy = button(window.plamenuText("chat-copy"), window.plamenuText("chat-copy-label-url", { label: label.toLocaleLowerCase() }), async () => {
      try {
        await navigator.clipboard.writeText(url)
        copy.textContent = window.plamenuText("chat-copied")
        window.setTimeout(() => { if (copy.isConnected) copy.textContent = window.plamenuText("chat-copy") }, 1200)
      } catch {
        input.focus()
        input.select()
        this.showError(window.plamenuText("chat-could-not-copy-automatically-the-link-is-selected"))
      }
    })
    const open = element('a', {
      className: 'xxivchat__share-open',
      href: url,
      target: '_blank',
      rel: 'noopener noreferrer',
      textContent: window.plamenuText("chat-open"),
      ariaLabel: window.plamenuText("chat-open-label", { label: label.toLocaleLowerCase() }),
      title: window.plamenuText("chat-open-label", { label: label.toLocaleLowerCase() })
    })
    return element('section', { className: 'xxivchat__share-setting' }, [
      element('span', { className: 'xxivchat__setting-copy' }, [
        element('strong', { textContent: label }),
        element('small', { textContent: description })
      ]),
      element('div', { className: 'xxivchat__share-row' }, [input, copy, open])
    ])
  }

  updatePreference (key, value) {
    this.preferences = normalizePreferences({ ...this.preferences, [key]: value })
    savePreferences(this.preferences)
    this.applyPreferences()
  }

  applyPreferences () {
    this.container.style.setProperty('--xxiv-font-size', `${this.preferences.fontSize}px`)
    const overlayBackground = overlayBackgroundAlphas(this.preferences.overlayBackgroundTransparency)
    for (const [surface, alpha] of Object.entries(overlayBackground)) {
      this.container.style.setProperty(`--xxiv-overlay-${surface}-alpha`, String(alpha))
    }
    const foregroundAlpha = overlayForegroundOpacity(this.preferences.overlayForegroundTransparency)
    this.container.style.setProperty('--xxiv-overlay-foreground-alpha', String(foregroundAlpha))
    this.container.style.setProperty('--xxiv-overlay-muted-alpha', String(roundAlpha(foregroundAlpha * 0.87)))
    this.container.style.setProperty('--xxiv-overlay-icon-alpha', String(roundAlpha(foregroundAlpha * 0.82)))
    this.container.style.setProperty('--xxiv-overlay-border-alpha', String(roundAlpha(foregroundAlpha * 0.3)))
    this.container.style.setProperty('--xxiv-overlay-active-alpha', String(roundAlpha(foregroundAlpha * 0.18)))
    this.container.classList.toggle('xxivchat--avatars-hidden', this.preferences.avatarMode === 'hidden')
    this.container.classList.toggle('xxivchat--avatars-large', this.preferences.avatarMode === 'large')
    this.container.classList.toggle('xxivchat--irc', this.preferences.avatarMode === 'irc')
    this.container.classList.toggle('xxivchat--contrast-dark', this.preferences.theme === 'contrast-dark')
    this.container.classList.toggle('xxivchat--contrast-light', this.preferences.theme === 'contrast-light')
    this.container.classList.toggle('xxivchat--plamenu-theme', this.preferences.theme === 'plamenu')
    for (const entry of this.messages.values()) {
      if (entry.system) {
        entry.item.hidden = !this.preferences.showSystemMessages
        continue
      }
      entry.time.textContent = this.formatTime(entry.message.createdAt)
      entry.time.hidden = !this.preferences.showTime
    }
    this.updateIrcTimeWidth()
    this.updateMessageClamp()
    if (this.messagesElement && this.stickToBottom) this.scheduleScrollToBottom()
  }

  updateIrcTimeWidth () {
    if (this.preferences.avatarMode !== 'irc' || !this.preferences.showTime) {
      this.container.style.removeProperty('--xxiv-irc-time-width')
      return
    }
    const suffixes = this.preferences.timeFormat === '12' ? [' AM', ' PM'] : ['']
    const clock = this.preferences.showSeconds ? '00:00:00' : '00:00'
    const probe = element('span', { className: 'xxivchat__time' })
    Object.assign(probe.style, {
      flex: 'none',
      fontSize: `${this.preferences.fontSize}px`,
      margin: '0',
      maxWidth: 'none',
      minWidth: '0',
      position: 'absolute',
      visibility: 'hidden',
      width: 'max-content'
    })
    this.container.append(probe)
    const width = Math.max(...suffixes.map(suffix => {
      probe.textContent = `[${clock}${suffix}] `
      return probe.getBoundingClientRect().width
    }))
    probe.remove()
    this.container.style.setProperty('--xxiv-irc-time-width', `${Math.ceil(width) + 1}px`)
  }

  renderProfilePanel (target) {
    this.closePanels()
    const profile = normalizeProfile(target)
    const panel = element('div', { className: 'xxivchat__panel xxivchat__profile' })
    const close = this.panelCloseButton(window.plamenuText("chat-close-profile"))
    panel.append(element('div', { className: 'xxivchat__panel-head' }, [
      element('strong', { textContent: window.plamenuText("chat-profile") }), close
    ]))

    const summary = element('div', { className: 'xxivchat__profile-summary' })
    const avatar = this.avatar(profile.avatarUrl, profile.displayName)
    avatar.classList.add('xxivchat__profile-avatar')
    summary.append(avatar)
    const copy = element('div', { className: 'xxivchat__profile-copy' }, [
      element('strong', { className: 'xxivchat__profile-name' }),
      element('span', { className: 'xxivchat__profile-handle', textContent: profileHandle(profile) })
    ])
    setDisplayName(copy.firstElementChild, profile.displayName, profile.nameEmojis)
    copy.append(this.roleIcon(profile.role))
    if (profile.kind === 'peertube' || profile.kind === 'fediverse') {
      const instance = profile.kind === 'peertube' ? { name: 'Plamenu', url: location.origin } : profile.instance
      const instanceLabel = [instance?.name || window.plamenuText("chat-fediverse"), instance?.version]
        .filter(Boolean)
        .join(' ')
      copy.append(element('span', {
        className: 'xxivchat__profile-instance',
        title: instance?.url ? window.plamenuText("chat-server-url", { url: instance.url }) : window.plamenuText("chat-fediverse-server")
      }, [
        this.instanceIcon(instance),
        element('span', { textContent: instanceLabel })
      ]))
    }
    summary.append(copy)
    panel.append(summary)

    if (profile.actorUrl) {
      const actorLink = element('a', {
        className: 'xxivchat__profile-link',
        href: profile.actorUrl,
        target: '_blank',
        rel: 'noopener noreferrer',
        textContent: profile.actorUrl
      })
      panel.append(actorLink)
    }
    if (this.canModerate() && profile.subjectKey !== this.self.subjectKey) {
      const moderation = button(window.plamenuText("chat-moderate"), window.plamenuText("chat-moderate-displayname", { displayName: profile.displayName }), event => {
        event.stopPropagation()
        this.openActionMenu(panel, moderation, profile, false, false)
      })
      moderation.className = 'xxivchat__profile-moderate'
      panel.append(moderation)
    }
    this.content.append(panel)
    this.profilePanel = panel
  }

  closePanels () {
    this.moderationPanelRequested = false
    for (const panel of [this.moderationPanel, this.usersPanel, this.preferencesPanel, this.profilePanel]) panel?.remove()
    this.closeActionMenu()
  }

  renderModerationState (state) {
    for (const panel of [this.usersPanel, this.preferencesPanel, this.profilePanel]) panel?.remove()
    this.moderationPanel?.remove()
    this.closeActionMenu()
    this.moderationPanelRequested = true
    const panel = element('div', { className: 'xxivchat__panel xxivchat__moderation' })
    const close = this.panelCloseButton(window.plamenuText("chat-close-moderation-panel"))
    panel.append(element('div', { className: 'xxivchat__panel-head' }, [
      element('strong', { textContent: window.plamenuText("chat-channel-moderation") }), close
    ]))

    if (this.self.role === 'admin') {
      const accessMode = select([
        ['all', window.plamenuText("chat-everyone")],
        ['no_guests', window.plamenuText("chat-accounts-only")],
        ['peertube_only', window.plamenuText("chat-plamenu-only")]
      ], state.settings.accessMode || 'all')
      accessMode.addEventListener('change', () => this.send({
        type: 'moderate', action: 'access', accessMode: accessMode.value
      }))
      panel.append(setting(
        window.plamenuText("chat-who-can-join"),
        window.plamenuText("chat-allowed-accounts"),
        accessMode
      ))

      const linkMode = select([
        ['accounts', window.plamenuText("chat-logged-in-accounts")],
        ['moderators', window.plamenuText("chat-moderators-only")],
        ['peertube', window.plamenuText("chat-plamenu-accounts")],
        ['everyone', window.plamenuText("chat-everyone")]
      ], normalizeLinkMode(state.settings.linkMode))
      linkMode.addEventListener('change', () => this.send({
        type: 'moderate', action: 'links', linkMode: linkMode.value
      }))
      panel.append(setting(
        window.plamenuText("chat-clickable-links"),
        window.plamenuText("chat-whose-urls-become-links"),
        linkMode
      ))

      const slowMode = numberInput(state.settings.slowModeSeconds || 0, 0, 300)
      const rateWindow = numberInput(state.settings.rateWindowSeconds || 10, 1, 300)
      const guestLimit = numberInput(state.settings.guestRateLimit || 3, 1, 100)
      const memberLimit = numberInput(state.settings.memberRateLimit || 5, 1, 100)
      const timeoutPresets = element('input', {
        value: (state.settings.timeoutPresets || [1, 10, 60, 1440]).join(', '),
        placeholder: '1, 10, 60, 1440'
      })
      panel.append(
        setting(window.plamenuText("chat-slow-mode"), window.plamenuText("chat-seconds-0-off"), slowMode),
        setting(window.plamenuText("chat-rate-window"), window.plamenuText("chat-seconds"), rateWindow),
        setting(window.plamenuText("chat-guest-limit"), window.plamenuText("chat-messages-per-window"), guestLimit),
        setting(window.plamenuText("chat-member-limit"), window.plamenuText("chat-messages-per-window"), memberLimit),
        setting(window.plamenuText("chat-timeout-presets"), window.plamenuText("chat-minutes-in-menus"), timeoutPresets),
        button(window.plamenuText("chat-save-limits"), window.plamenuText("chat-save-channel-limits"), () => this.send({
          type: 'moderate',
          action: 'settings',
          slowModeSeconds: Number(slowMode.value),
          rateWindowSeconds: Number(rateWindow.value),
          guestRateLimit: Number(guestLimit.value),
          memberRateLimit: Number(memberLimit.value),
          timeoutPresets: timeoutPresets.value.split(',').map(value => Number(value.trim())).filter(Number.isFinite)
        }))
      )
    }

    panel.append(element('h4', { textContent: window.plamenuText("chat-active-bans-and-timeouts") }))
    if (!state.bans.length) panel.append(element('p', { className: 'xxivchat__quiet', textContent: window.plamenuText("chat-none") }))
    for (const ban of state.bans) {
      panel.append(element('div', { className: 'xxivchat__moderation-row' }, [
        element('span', { textContent: `${ban.displayName}${ban.expiresAt ? " " + window.plamenuText("chat-until-date", { date: new Date(ban.expiresAt).toLocaleString(document.documentElement.lang) }) : ''}` }),
        button(window.plamenuText("chat-remove"), window.plamenuText("chat-remove-restriction-for-displayname", { displayName: ban.displayName }), () => this.send({
          type: 'moderate', action: 'unban', subjectKey: ban.subjectKey, displayName: ban.displayName
        }))
      ]))
    }

    panel.append(element('h4', { textContent: window.plamenuText("chat-assigned-moderators") }))
    if (!state.moderators.length) panel.append(element('p', { className: 'xxivchat__quiet', textContent: window.plamenuText("chat-none") }))
    for (const moderator of state.moderators) {
      const row = [element('span', { textContent: moderator.displayName })]
      if (this.self.role === 'admin') row.push(button(window.plamenuText("chat-remove"), window.plamenuText("chat-remove-displayname", { displayName: moderator.displayName }), () => this.send({
        type: 'moderate', action: 'demote', subjectKey: moderator.subjectKey, displayName: moderator.displayName
      })))
      panel.append(element('div', { className: 'xxivchat__moderation-row' }, row))
    }
    this.content.append(panel)
    this.moderationPanel = panel
  }

  applySettings (settings) {
    const seconds = Number(settings?.slowModeSeconds || 0)
    this.status.title = seconds ? window.plamenuText("chat-slow-mode-seconds-seconds", { seconds: seconds }) : ''
    for (const entry of this.messages.values()) {
      if (!entry.system && entry.body) this.renderMessageBody(entry.body, entry.message)
    }
  }

  renderMessageBody (body, message) {
    body.replaceChildren()
    const clickable = canLinkifyMessage(message, this.currentSettings?.linkMode)
    for (const part of messageBodyParts(message.body)) {
      if (!part.url || !clickable) {
        body.append(document.createTextNode(part.text))
        continue
      }
      body.append(element('a', {
        className: 'xxivchat__message-link',
        href: part.url,
        target: '_blank',
        rel: 'noopener noreferrer nofollow ugc',
        referrerPolicy: 'no-referrer',
        textContent: part.text,
        ariaLabel: window.plamenuText("chat-open-text-in-a-new-tab", { text: part.text }),
        title: window.plamenuText("chat-open-text-in-a-new-tab", { text: part.text })
      }))
    }
  }

  canModerate () {
    return this.self && (this.self.role === 'admin' || this.self.role === 'moderator')
  }

  canDeleteMessage (message) {
    const role = this.self?.role
    if (!['member', 'moderator', 'admin'].includes(role)) return false
    if (message.authorKey === this.self.subjectKey || role === 'admin') return true
    return role === 'moderator' && ['member', 'moderator'].includes(message.authorRole)
  }

  async signOut () {
    if (this.self?.kind === 'fediverse') {
      try {
        await this.api(this.roomAuthPath('logout'), { method: 'POST', frameSession: this.frameSession, keepalive: true })
      } catch (error) {
        this.showError(error.message)
        return
      }
    }
    this.frameSession = undefined
    clearGuest()
    await this.replaceConnection({ viewerOnly: true })
  }

  showError (message) {
    this.errorElement?.remove()
    this.errorElement = element('div', { className: 'xxivchat__toast', textContent: message })
    this.content.append(this.errorElement)
    window.setTimeout(() => this.errorElement?.remove(), 5000)
  }

  send (payload) {
    if (this.socket?.readyState !== WebSocket.OPEN) return false
    this.socket.send(JSON.stringify(payload))
    return true
  }

  onClose (event) {
    if (this.destroyed || event.target !== this.socket) return
    clearTimeout(this.connectionWatchdogTimer)
    clearTimeout(this.connectionHealthTimer)
    clearTimeout(this.resumeProbeTimer)
    this.socket = null
    this.connectionReady = false
    this.status.textContent = window.plamenuText("chat-disconnected")
    if (event.code === 4001) {
      this.viewerOnly = true
      this.reconnectFailures = 0
      this.scheduleReconnect({ immediate: true })
      return
    }
    if (event.code !== 1008) {
      this.handleConnectionFailure()
    }
  }

  bindConnectionLifecycle () {
    document.addEventListener('visibilitychange', this.visibilityChangeHandler)
    window.addEventListener('online', this.onlineHandler)
    window.addEventListener('offline', this.offlineHandler)
    window.addEventListener('pageshow', this.pageShowHandler)
    window.addEventListener('pagehide', this.pageHideHandler)
  }

  onVisibilityChange () {
    if (document.visibilityState === 'hidden') {
      clearTimeout(this.connectionHealthTimer)
      clearTimeout(this.resumeProbeTimer)
      return
    }
    this.queueConnectionRecovery()
  }

  onOffline () {
    clearTimeout(this.reconnectTimer)
    clearTimeout(this.connectionHealthTimer)
    clearTimeout(this.resumeProbeTimer)
    this.reconnectTimer = null
    this.connectionHealthTimer = null
    this.resumeProbeTimer = null
    this.status.textContent = window.plamenuText("chat-offline")
  }

  queueConnectionRecovery (force = false) {
    if (this.destroyed) return
    this.resumeRecoveryForce ||= force
    clearTimeout(this.resumeRecoveryTimer)
    this.resumeRecoveryTimer = window.setTimeout(() => {
      const shouldForce = this.resumeRecoveryForce
      this.resumeRecoveryForce = false
      this.recoverConnection(shouldForce)
    }, 100)
  }

  recoverConnection (force = false) {
    if (this.destroyed || navigator.onLine === false) return
    if (force || this.socket?.readyState !== WebSocket.OPEN || !this.connectionReady) {
      this.stopCurrentConnection('Page resumed')
      this.connect({ viewerOnly: this.viewerOnly }).catch(error => this.handleConnectionFailure(error))
      return
    }
    this.probeConnection()
  }

  probeConnection () {
    clearTimeout(this.connectionHealthTimer)
    this.connectionHealthTimer = null
    clearTimeout(this.resumeProbeTimer)
    const socket = this.socket
    try {
      socket.send(JSON.stringify({ type: 'ping' }))
    } catch {
      this.stopCurrentConnection('Liveness check failed')
      this.scheduleReconnect({ immediate: true })
      return
    }
    this.resumeProbeTimer = window.setTimeout(() => {
      if (socket !== this.socket || this.destroyed) return
      this.stopCurrentConnection('Liveness check timed out')
      this.scheduleReconnect({ immediate: true })
    }, RESUME_PROBE_TIMEOUT_MS)
  }

  scheduleConnectionHealthCheck () {
    clearTimeout(this.connectionHealthTimer)
    this.connectionHealthTimer = null
    if (this.destroyed || !this.connectionReady || document.visibilityState === 'hidden') return
    this.connectionHealthTimer = window.setTimeout(() => {
      this.connectionHealthTimer = null
      if (document.visibilityState !== 'hidden') this.probeConnection()
    }, CONNECTION_HEALTH_INTERVAL_MS)
  }

  stopCurrentConnection (reason) {
    clearTimeout(this.connectionWatchdogTimer)
    clearTimeout(this.connectionHealthTimer)
    clearTimeout(this.resumeProbeTimer)
    this.connectionAbortController?.abort()
    this.connectionAbortController = null
    this.connectionAttempt += 1
    this.connectionReady = false
    const previous = this.socket
    this.socket = null
    if (previous && previous.readyState < WebSocket.CLOSING) previous.close(1000, reason)
  }

  handleConnectionFailure (error) {
    if (this.destroyed) return
    this.connectionReady = false

    if (error?.status && error.status < 500 && !error.retryable) {
      if (!this.viewerOnly) {
        if (error.status === 401 && loadGuest()) clearGuest()
        this.pendingNotice = error.message
        this.viewerOnly = true
        this.reconnectFailures = 0
        this.status.textContent = window.plamenuText("chat-reconnecting")
        this.scheduleReconnect({ immediate: true })
        return
      }
      this.status.textContent = window.plamenuText("chat-unavailable")
      if (!this.overlay) this.showError(error.message)
      return
    }

    this.reconnectFailures += 1
    if (navigator.onLine === false) {
      this.status.textContent = window.plamenuText("chat-offline")
      return
    }
    this.status.textContent = window.plamenuText("chat-reconnecting")
    if (!this.reconnectNoticeShown && !this.overlay) {
      this.reconnectNoticeShown = true
      this.showError(window.plamenuText("chat-connection-lost-retrying-automatically"))
    }
    this.scheduleReconnect()
  }

  scheduleReconnect ({ immediate = false } = {}) {
    if (this.destroyed || navigator.onLine === false) return
    clearTimeout(this.reconnectTimer)
    const delay = immediate ? 0 : reconnectDelay(this.reconnectFailures)
    this.reconnectTimer = window.setTimeout(() => {
      this.reconnectTimer = null
      this.connect({ viewerOnly: this.viewerOnly }).catch(error => this.handleConnectionFailure(error))
    }, delay)
  }

  roomAuthPath (action) {
    return window.parent === window ? `/api/${action}` : `/api/rooms/${encodeURIComponent(this.video.uuid)}/${action}`
  }

  async api (path, options = {}) {
    const headers = new Headers(this.options.peertubeHelpers.getAuthHeader() || {})
    if (options.body !== undefined) headers.set('Content-Type', 'application/json')
    if (options.frameSession) headers.set('X-Chat-Frame-Session', options.frameSession)
    const response = await fetch(`${this.baseRoute}${path}`, {
      method: options.method || 'GET',
      headers,
      credentials: 'same-origin',
      signal: options.signal,
      keepalive: options.keepalive,
      body: options.body === undefined ? undefined : JSON.stringify(options.body)
    })
    if (response.status === 204) return null
    const data = await response.json().catch(() => ({}))
    if (!response.ok) {
      const error = new Error(data.error || window.plamenuText("chat-request-failed-with-status", { status: response.status }))
      error.status = response.status
      error.retryable = isRetryableHttpFailure(response.status, data)
      throw error
    }
    return data
  }

  icon (name, alt = iconAlt(name)) {
    if (name === 'fediverse') {
      const icon = element('span', {
        className: `xxivchat__icon xxivchat__icon--${name}`,
        role: 'img',
        ariaLabel: alt,
        title: alt
      })
      icon.style.setProperty('--xxiv-icon-mask', `url("${this.assetBase}/${name}.svg")`)
      return icon
    }

    return element('img', {
      className: `xxivchat__icon xxivchat__icon--${name}`,
      src: name === 'plamenu' ? '/pwa/icon-192.png' : `${this.assetBase}/${name}.svg`,
      alt,
      title: alt
    })
  }

  instanceIcon (instance) {
    const label = instance?.name ? window.plamenuText("chat-name-server", { name: instance.name }) : window.plamenuText("chat-fediverse-server")
    const software = String(instance?.name || '').toLowerCase()
    const fallback = ['peertube', 'plamenu'].includes(software) ? software : 'fediverse'
    if (!instance?.iconUrl) return this.icon(fallback, label)

    const image = element('img', {
      className: 'xxivchat__icon xxivchat__icon--instance',
      src: instance.iconUrl,
      alt: label,
      title: label,
      loading: 'lazy',
      referrerPolicy: 'no-referrer'
    })
    image.addEventListener('error', () => image.replaceWith(this.icon(fallback, label)), { once: true })
    return image
  }

  avatar (url, name) {
    const initials = avatarInitials(name)
    const avatar = element('span', {
      className: 'xxivchat__avatar',
      title: window.plamenuText("chat-name-avatar", { name: name }),
      role: 'img',
      ariaLabel: window.plamenuText("chat-name-avatar", { name: name }),
      textContent: initials
    })
    avatar.style.setProperty('--xxiv-avatar-hue', String(avatarHue(name)))
    if (url) {
      avatar.classList.add('xxivchat__avatar--image')
      avatar.textContent = ''
      const image = element('img', {
        src: url,
        alt: '',
        ariaHidden: 'true',
        title: window.plamenuText("chat-name-avatar", { name: name }),
        loading: 'lazy'
      })
      image.addEventListener('error', () => {
        image.remove()
        avatar.classList.remove('xxivchat__avatar--image')
        avatar.textContent = initials
      }, { once: true })
      avatar.append(image)
    }
    return avatar
  }

  panelCloseButton (label) {
    const close = button('×', label, () => this.closePanels())
    close.className = 'xxivchat__icon-button xxivchat__panel-close'
    return close
  }

  roleIcon (role) {
    const roleName = role === 'admin' ? window.plamenuText("chat-channel-owner") : role === 'moderator' ? window.plamenuText("chat-moderator") : ''
    const mark = element('span', {
      className: `xxivchat__role-mark xxivchat__role-mark--${role}`,
      title: roleName,
      hidden: role !== 'admin' && role !== 'moderator'
    })
    if (!mark.hidden) mark.append(this.icon(role === 'admin' ? 'camera' : 'shield', roleName))
    return mark
  }

  destroy () {
    if (this.frameLayoutHandler) window.removeEventListener('message', this.frameLayoutHandler)
    if (this.destroyed) return
    this.destroyed = true
    this.connectionAttempt += 1
    clearTimeout(this.reconnectTimer)
    clearTimeout(this.connectionWatchdogTimer)
    clearTimeout(this.connectionHealthTimer)
    clearTimeout(this.resumeProbeTimer)
    clearTimeout(this.resumeRecoveryTimer)
    clearTimeout(this.clampResizeTimer)
    this.connectionAbortController?.abort()
    window.cancelAnimationFrame(this.scrollFrame)
    window.cancelAnimationFrame(this.clampFrame)
    this.pendingClampEntries.clear()
    this.messagesResizeObserver?.disconnect()
    window.removeEventListener('pointerup', this.messagePointerEndHandler)
    window.removeEventListener('pointercancel', this.messagePointerEndHandler)
    document.removeEventListener('visibilitychange', this.visibilityChangeHandler)
    window.removeEventListener('online', this.onlineHandler)
    window.removeEventListener('offline', this.offlineHandler)
    window.removeEventListener('pageshow', this.pageShowHandler)
    window.removeEventListener('pagehide', this.pageHideHandler)
    this.layoutQuery?.removeEventListener('change', this.layoutChangeHandler)
    this.closeMentionAutocomplete()
    this.closeActionMenu()
    this.cancelMessageEdit()
    this.detachPlayer()
    this.placeholderHost?.style.removeProperty('--xxivchat-panel-width')
    this.socket?.close(1000, 'Page changed')
    this.container.remove()
  }
}

async function mountStandalone ({ root, videoUuid, mode, baseRoute, staticBase }) {
  if (!root || !videoUuid || !baseRoute || !staticBase) {
    throw new Error(window.plamenuText("chat-invalid-standalone-chat-configuration"))
  }

  const normalizedBaseRoute = baseRoute.replace(/\/$/, '')
  const normalizedStaticBase = staticBase.replace(/\/$/, '')
  const helpers = {
    getAuthHeader: () => undefined,
    getBaseRouterRoute: () => normalizedBaseRoute,
    getBaseStaticRoute: () => normalizedStaticBase
  }
  const response = await fetch(`${normalizedBaseRoute}/api/rooms/${encodeURIComponent(videoUuid)}`, {
    headers: helpers.getAuthHeader(),
    credentials: 'same-origin'
  })
  const room = await response.json().catch(() => ({}))
  if (!response.ok) throw new Error(room.error || window.plamenuText("chat-could-not-load-chat-status", { status: response.status }))
  if (!room.enabled) throw new Error(window.plamenuText("chat-chat-is-disabled-for-this-video"))

  const container = element('section', {
    id: CONTAINER_ID,
    className: 'xxivchat xxivchat--standalone'
  })
  container.setAttribute('aria-label', mode === 'overlay' ? window.plamenuText("chat-video-chat-overlay") : window.plamenuText("chat-video-chat"))
  root.append(container)

  const client = new ChatClient({
    options: { peertubeHelpers: helpers },
    video: { uuid: videoUuid },
    room,
    container,
    baseRoute: normalizedBaseRoute,
    mode: mode === 'overlay' ? 'overlay' : 'standalone'
  })
  await client.start()
  return client
}

function reconnectDelay (failures) {
  const exponent = Math.max(0, Math.min(5, Number(failures || 1) - 1))
  return Math.min(RECONNECT_MAX_DELAY_MS, RECONNECT_MIN_DELAY_MS * (2 ** exponent))
}

function isRetryableHttpFailure (status, data = {}) {
  if (status >= 500 || [408, 425, 429].includes(status)) return true
  return status === 404 && !data.error
}

function element (tag, properties = {}, children = []) {
  const node = document.createElement(tag)
  for (const [key, value] of Object.entries(properties)) {
    if (value === undefined || value === null) continue
    node[key] = value
  }
  for (const child of children) node.append(child)
  return node
}

function displayNameParts (displayName, nameEmojis) {
  const name = String(displayName || '')
  const emojis = new Map()
  for (const candidate of Array.isArray(nameEmojis) ? nameEmojis : []) {
    const shortcode = typeof candidate?.shortcode === 'string' ? candidate.shortcode : ''
    const staticUrl = typeof candidate?.staticUrl === 'string' ? candidate.staticUrl : ''
    if (!/^[A-Za-z0-9_]{1,64}$/.test(shortcode) || emojis.has(shortcode) || !name.includes(`:${shortcode}:`)) continue
    try {
      const url = new URL(staticUrl)
      if (url.protocol !== 'https:' || url.username || url.password) continue
      emojis.set(shortcode, url.toString())
    } catch {}
  }
  if (!emojis.size) return [{ text: name }]

  const parts = []
  const pattern = /:([A-Za-z0-9_]{1,64}):/g
  let cursor = 0
  for (const match of name.matchAll(pattern)) {
    const staticUrl = emojis.get(match[1])
    if (!staticUrl) continue
    if (match.index > cursor) parts.push({ text: name.slice(cursor, match.index) })
    parts.push({ shortcode: match[1], staticUrl })
    cursor = match.index + match[0].length
  }
  if (cursor < name.length) parts.push({ text: name.slice(cursor) })
  return parts.length ? parts : [{ text: name }]
}

function setDisplayName (target, displayName, nameEmojis) {
  target.replaceChildren()
  for (const part of displayNameParts(displayName, nameEmojis)) {
    if (part.text !== undefined) {
      target.append(document.createTextNode(part.text))
      continue
    }
    const fallback = `:${part.shortcode}:`
    const image = element('img', {
      className: 'xxivchat__name-emoji',
      src: part.staticUrl,
      alt: fallback,
      title: fallback,
      draggable: false,
      loading: 'lazy',
      decoding: 'async',
      referrerPolicy: 'no-referrer'
    })
    image.addEventListener('error', () => image.replaceWith(document.createTextNode(fallback)), { once: true })
    target.append(image)
  }
}

function button (text, label, action) {
  const node = element('button', { type: 'button', textContent: text, ariaLabel: label, title: label })
  node.addEventListener('click', action)
  return node
}

function numberInput (value, min, max) {
  return element('input', { type: 'number', min, max, value })
}

function checkbox (checked) {
  return element('input', { type: 'checkbox', checked: Boolean(checked) })
}

function percentageRange (value, min, max, label) {
  const input = element('input', {
    type: 'range',
    min,
    max,
    step: 1,
    value,
    ariaLabel: label,
    title: label
  })
  const output = element('output', {
    className: 'xxivchat__range-output',
    textContent: `${value}%`,
    ariaLive: 'polite'
  })
  return {
    input,
    output,
    control: element('span', { className: 'xxivchat__range-control' }, [input, output])
  }
}

function select (options, value) {
  const node = element('select')
  for (const [optionValue, label] of options) {
    node.append(element('option', { value: optionValue, textContent: label, selected: optionValue === value }))
  }
  return node
}

function setting (label, description, input) {
  return element('label', { className: 'xxivchat__setting' }, [
    element('span', { className: 'xxivchat__setting-copy' }, [
      element('strong', { textContent: label }),
      element('small', { textContent: description })
    ]),
    input
  ])
}

function durationLabel (minutes) {
  if (minutes % 1440 === 0) return window.plamenuText("chat-count-d", { count: minutes / 1440 })
  if (minutes % 60 === 0) return window.plamenuText("chat-count-h", { count: minutes / 60 })
  return window.plamenuText("chat-minutes-m", { minutes: minutes })
}

function ircRolePrefix (role) {
  if (role === 'admin') return '@'
  if (role === 'moderator') return '%'
  return ''
}

function normalizeLinkMode (value) {
  return LINK_MODES.has(value) ? value : 'accounts'
}

function canLinkifyMessage (message, linkMode) {
  const mode = normalizeLinkMode(linkMode)
  if (mode === 'everyone') return ['guest', 'fediverse', 'peertube'].includes(message?.authorKind)
  if (mode === 'moderators') return message?.authorRole === 'admin' || message?.authorRole === 'moderator'
  if (mode === 'peertube') return message?.authorKind === 'peertube'
  return message?.authorKind === 'peertube' || message?.authorKind === 'fediverse'
}

function messageBodyParts (body) {
  const text = String(body || '')
  const parts = []
  const pattern = /https?:\/\/[^\s<>"'`]+/gi
  let cursor = 0
  for (const match of text.matchAll(pattern)) {
    const candidate = trimUrlCandidate(match[0])
    if (!candidate) continue
    let url
    try {
      url = new URL(candidate)
      if (!['http:', 'https:'].includes(url.protocol)) continue
    } catch {
      continue
    }
    if (match.index > cursor) parts.push({ text: text.slice(cursor, match.index) })
    parts.push({ text: candidate, url: url.toString() })
    cursor = match.index + candidate.length
  }
  if (cursor < text.length) parts.push({ text: text.slice(cursor) })
  return parts.length ? parts : [{ text }]
}

function trimUrlCandidate (candidate) {
  let value = candidate.replace(/[.,!?;:]+$/u, '')
  const pairs = [['(', ')'], ['[', ']'], ['{', '}']]
  let changed = true
  while (changed && value) {
    changed = false
    for (const [open, close] of pairs) {
      if (!value.endsWith(close)) continue
      const opens = value.split(open).length - 1
      const closes = value.split(close).length - 1
      if (closes > opens) {
        value = value.slice(0, -1)
        changed = true
      }
    }
  }
  return value
}

function iconAlt (name) {
  return ({
    camera: window.plamenuText("chat-channel-owner"),
    chat: window.plamenuText("chat-chat"),
    chevron: window.plamenuText("chat-toggle-chat"),
    fediverse: window.plamenuText("chat-fediverse"),
    logout: window.plamenuText("chat-leave-chat-identity"),
    overlay: window.plamenuText("chat-overlay-chat"),
    peertube: 'PeerTube',
    plamenu: 'Plamenu',
    settings: window.plamenuText("chat-settings"),
    shield: window.plamenuText("chat-moderator"),
    smile: window.plamenuText("chat-emoji"),
    users: window.plamenuText("chat-users-in-chat")
  })[name] || name
}

function avatarInitials (name) {
  const letters = Array.from(String(name || '?').trim().replace(/\s+/g, ''))
  return (letters.slice(0, 2).join('') || '?').toLocaleUpperCase()
}

function avatarHue (name) {
  let hash = 0
  for (const character of String(name || '').toLocaleLowerCase()) {
    hash = ((hash * 31) + character.codePointAt(0)) >>> 0
  }
  return hash % 360
}

function messageMentions (body, displayName) {
  const name = String(displayName || '').trim()
  if (!name) return false
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  return new RegExp(`(^|\\s)@${escaped}(?=$|[\\s,.!?;:])`, 'iu').test(String(body || ''))
}

function mentionContextAtCaret (value, selectionStart, selectionEnd) {
  const start = Number.isInteger(selectionStart) ? selectionStart : String(value || '').length
  const end = Number.isInteger(selectionEnd) ? selectionEnd : start
  if (start !== end) return null
  const before = String(value || '').slice(0, start)
  const mentionStart = before.lastIndexOf('@')
  if (mentionStart < 0) return null
  if (mentionStart > 0 && /[\p{L}\p{N}_@]/u.test(before[mentionStart - 1])) return null
  const query = before.slice(mentionStart + 1)
  if (!query.trim() || /[\r\n@]/u.test(query)) return null
  return { start: mentionStart, end: start, query }
}

function normalizeMentionSearch (value) {
  return String(value || '').normalize('NFKC').toLocaleLowerCase().replace(/\s+/gu, '')
}

function mentionCandidates (users, query) {
  const needle = normalizeMentionSearch(query)
  if (!needle) return []
  const seen = new Set()
  return (users || []).map((user, order) => {
    const displayName = String(user.displayName || '').trim()
    const normalized = normalizeMentionSearch(displayName)
    return { displayName, index: normalized.indexOf(needle), normalized, order, user }
  }).filter(candidate => {
    if (!candidate.displayName || candidate.index < 0 || seen.has(candidate.normalized)) return false
    seen.add(candidate.normalized)
    return true
  }).sort((left, right) => {
    const leftStarts = left.index === 0 ? 0 : 1
    const rightStarts = right.index === 0 ? 0 : 1
    return leftStarts - rightStarts || left.index - right.index || left.order - right.order || left.displayName.localeCompare(right.displayName)
  }).map(candidate => candidate.user)
}

function normalizeMessageInput (value) {
  const lines = String(value || '').replace(/\r\n?/g, '\n').replace(/\u0000/g, '').split('\n')
  let previousLineWasBlank = false
  return lines.filter(line => {
    const blank = /^[\t ]*$/.test(line)
    if (blank && previousLineWasBlank) return false
    previousLineWasBlank = blank
    return true
  }).join('\n').trim()
}

function messageLineCount (body) {
  return body.split('\n').length
}

function storageGet (key) {
  try { return localStorage.getItem(key) } catch { return null }
}

function storageSet (key, value) {
  try { localStorage.setItem(key, value) } catch {}
}

function storageRemove (key) {
  try { localStorage.removeItem(key) } catch {}
}

function loadGuest () {
  try {
    const value = JSON.parse(storageGet(GUEST_KEY))
    return typeof value?.token === 'string' && typeof value?.name === 'string' ? value : null
  } catch { return null }
}

function saveGuest (guest) {
  storageSet(GUEST_KEY, JSON.stringify(guest))
}

function clearGuest () {
  storageRemove(GUEST_KEY)
}

function loadLastGuestName () {
  return storageGet(GUEST_NAME_KEY) || loadGuest()?.name || ''
}

function saveLastGuestName (name) {
  storageSet(GUEST_NAME_KEY, String(name || '').slice(0, 32))
}

function loadLastFediverseInstance () {
  return storageGet(FEDIVERSE_INSTANCE_KEY) || ''
}

function saveLastFediverseInstance (instance) {
  storageSet(FEDIVERSE_INSTANCE_KEY, String(instance || '').slice(0, 255))
}

function loadComposerHeight () {
  const height = Number(storageGet(COMPOSER_HEIGHT_KEY))
  return Number.isFinite(height) ? height : DEFAULT_COMPOSER_HEIGHT
}

function saveComposerHeight (height) {
  storageSet(COMPOSER_HEIGHT_KEY, String(Math.round(height)))
}

function loadPanelWidth () {
  const width = Number(storageGet(PANEL_WIDTH_KEY))
  return Number.isFinite(width) && width >= MIN_PANEL_WIDTH ? Math.min(MAX_PANEL_WIDTH, width) : null
}

function savePanelWidth (width) {
  storageSet(PANEL_WIDTH_KEY, String(Math.round(width)))
}

function normalizePresentation (stored, fallback) {
  return stored === 'overlay' || stored === 'sidebar' ? stored : fallback
}

function loadPresentations () {
  return {
    windowed: normalizePresentation(storageGet(WINDOWED_PRESENTATION_KEY), 'sidebar'),
    fullscreen: normalizePresentation(
      storageGet(FULLSCREEN_PRESENTATION_KEY) || storageGet(LEGACY_PRESENTATION_KEY),
      'overlay'
    )
  }
}

function savePresentation (fullscreen, presentation) {
  storageSet(
    fullscreen ? FULLSCREEN_PRESENTATION_KEY : WINDOWED_PRESENTATION_KEY,
    presentation === 'overlay' ? 'overlay' : 'sidebar'
  )
}

function normalizePreferences (value = {}) {
  const legacyFontSize = Number(storageGet(FONT_SIZE_KEY))
  const fontSize = FONT_SIZES.includes(Number(value.fontSize))
    ? Number(value.fontSize)
    : (FONT_SIZES.includes(legacyFontSize) ? legacyFontSize : DEFAULT_PREFERENCES.fontSize)
  return {
    fontSize,
    showTime: typeof value.showTime === 'boolean' ? value.showTime : DEFAULT_PREFERENCES.showTime,
    timeFormat: ['12', '24'].includes(value.timeFormat) ? value.timeFormat : DEFAULT_PREFERENCES.timeFormat,
    showSeconds: typeof value.showSeconds === 'boolean' ? value.showSeconds : DEFAULT_PREFERENCES.showSeconds,
    showSystemMessages: typeof value.showSystemMessages === 'boolean' ? value.showSystemMessages : DEFAULT_PREFERENCES.showSystemMessages,
    expandTallMessages: typeof value.expandTallMessages === 'boolean' ? value.expandTallMessages : DEFAULT_PREFERENCES.expandTallMessages,
    avatarMode: ['compact', 'hidden', 'large', 'irc'].includes(value.avatarMode) ? value.avatarMode : DEFAULT_PREFERENCES.avatarMode,
    theme: ['plamenu', 'contrast-dark', 'contrast-light'].includes(value.theme) ? value.theme : DEFAULT_PREFERENCES.theme,
    overlayBackgroundTransparency: boundedInteger(
      value.overlayBackgroundTransparency,
      0,
      100,
      DEFAULT_PREFERENCES.overlayBackgroundTransparency
    ),
    overlayForegroundTransparency: boundedInteger(
      value.overlayForegroundTransparency,
      0,
      MAX_OVERLAY_FOREGROUND_TRANSPARENCY,
      DEFAULT_PREFERENCES.overlayForegroundTransparency
    )
  }
}

function boundedInteger (value, min, max, fallback) {
  const numeric = Number(value)
  if (!Number.isFinite(numeric)) return fallback
  return Math.min(max, Math.max(min, Math.round(numeric)))
}

function roundAlpha (value) {
  return Number(Math.min(1, Math.max(0, value)).toFixed(3))
}

function overlayBackgroundAlphas (transparency) {
  const normalized = boundedInteger(transparency, 0, 100, DEFAULT_OVERLAY_BACKGROUND_TRANSPARENCY)
  const opacity = 1 - (normalized / 100)
  const defaultOpacity = 1 - (DEFAULT_OVERLAY_BACKGROUND_TRANSPARENCY / 100)
  const scale = currentAlpha => roundAlpha(
    opacity <= defaultOpacity
      ? currentAlpha * (opacity / defaultOpacity)
      : currentAlpha + ((1 - currentAlpha) * ((opacity - defaultOpacity) / (1 - defaultOpacity)))
  )
  return {
    bar: scale(0.6),
    message: scale(0.62),
    hover: scale(0.82),
    mentioned: scale(0.78),
    control: scale(0.56)
  }
}

function overlayForegroundOpacity (transparency) {
  const normalized = boundedInteger(transparency, 0, MAX_OVERLAY_FOREGROUND_TRANSPARENCY, 0)
  return roundAlpha(1 - (normalized / 100))
}

function loadPreferences () {
  try {
    return normalizePreferences(JSON.parse(storageGet(PREFERENCES_KEY)) || {})
  } catch {
    return normalizePreferences()
  }
}

function savePreferences (preferences) {
  storageSet(PREFERENCES_KEY, JSON.stringify(preferences))
  storageSet(FONT_SIZE_KEY, String(preferences.fontSize))
}

function normalizeProfile (target) {
  return {
    subjectKey: target.subjectKey || target.authorKey,
    displayName: target.displayName || target.authorName || window.plamenuText("chat-user"),
    kind: target.kind || target.authorKind || 'guest',
    role: target.role || target.authorRole || 'member',
    actorUrl: target.actorUrl || null,
    avatarUrl: target.avatarUrl || null,
    nameEmojis: target.nameEmojis || target.authorNameEmojis || [],
    instance: target.instance || null
  }
}

function profileHandle (profile) {
  if (profile.kind === 'guest') return window.plamenuText("chat-guest")
  if (!profile.actorUrl) return profile.kind === 'fediverse' ? window.plamenuText("chat-fediverse-account") : window.plamenuText("chat-plamenu-account")
  try {
    const url = new URL(profile.actorUrl)
    const mastodonName = url.pathname.match(/^\/@([^/]+)/)?.[1]
    const peerTubeName = url.pathname.match(/^\/accounts\/([^/]+)/)?.[1]
    const username = decodeURIComponent(mastodonName || peerTubeName || '')
    if (username) return `@${username}@${url.host}`
    return url.host
  } catch {
    return profile.kind === 'fediverse' ? window.plamenuText("chat-fediverse-account") : window.plamenuText("chat-plamenu-account")
  }
}

export { mountStandalone }
