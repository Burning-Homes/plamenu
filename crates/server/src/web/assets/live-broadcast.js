// Progressive enhancement for native live. The HTML management/RTMP path
// works without JavaScript; this path uses the same broadcast and HLS session.
(() => {
  'use strict';
  const health = document.querySelector('[data-studio-health]');
  let healthTimer;
  async function refreshHealth() {
    if (!health || !health.isConnected) return;
    if (!document.hidden) {
      try {
        const response = await fetch(health.dataset.studioHealth, {credentials: 'same-origin', cache: 'no-store'});
        if (!response.ok) throw new Error();
        const sample = await response.json();
        const monitor = document.querySelector('[data-studio-monitor]');
        monitor.hidden = !sample.live;
        if (!sample.live) monitor.querySelector('video').pause();
        const uptime = Number.isFinite(sample.uptime) ?
          [Math.floor(sample.uptime / 3600), Math.floor(sample.uptime / 60) % 60, sample.uptime % 60]
            .map(n => String(n).padStart(2, '0')).join(':') : null;
        const metrics = {...sample, uptime, bitrate: sample.bitrate == null ? null : sample.bitrate + ' kb/s'};
        health.querySelectorAll('[data-metric]').forEach(node => { node.textContent = metrics[node.dataset.metric] ?? '—'; });
        document.querySelector('[data-studio-state]').textContent = sample.state;
      } catch {
        health.querySelectorAll('[data-metric]').forEach(node => { node.textContent = '—'; });
        health.querySelector('[data-metric="signal"]').textContent = health.dataset.unavailable;
      }
    }
    healthTimer = window.setTimeout(refreshHealth, 5000);
  }
  refreshHealth();
  window.addEventListener('pagehide', () => clearTimeout(healthTimer));
  window.addEventListener('pageshow', event => { if (event.persisted) refreshHealth(); });
  const details = document.querySelector('[data-studio-details]');
  details?.addEventListener('submit', async event => {
    event.preventDefault();
    const feedback = details.querySelector('[data-studio-feedback]');
    const button = details.querySelector('button');
    button.disabled = true;
    try {
      const response = await fetch(details.action, {method:'POST', headers:{Accept:'application/json'},
        body:new URLSearchParams(new FormData(details))});
      const result = await response.json();
      if (!response.ok) throw new Error(result.error || health.dataset.unavailable);
      document.querySelector('[data-studio-title]').textContent = result.title;
      feedback.textContent = result.message;
    } catch (error) {
      feedback.textContent = error.message;
    } finally { button.disabled = false; }
  });
  const room = document.querySelector('[data-studio-room]');
  const chat = room?.querySelector('[data-stream-chat]');
  if (chat && !room.hidden) chat.open = true;
  const chatToggle = document.querySelector('[data-studio-chat-toggle]');
  chatToggle?.addEventListener('submit', async event => {
    event.preventDefault();
    const button = chatToggle.querySelector('button');
    button.disabled = true;
    try {
      const response = await fetch(chatToggle.action, {method:'POST', credentials:'same-origin',
        headers: {Accept:'application/json'}, body: new URLSearchParams(new FormData(chatToggle))});
      if (!response.ok) throw new Error();
      const enabled = await response.json();
      room.hidden = !enabled;
      const frame = chat.querySelector('iframe');
      if (!enabled && frame) {
        const template = document.createElement('template');
        frame.replaceWith(template);
        template.content.append(frame);
      }
      chat.open = enabled;
      chatToggle.elements.enabled.value = enabled ? 'off' : 'on';
      button.textContent = enabled ? chatToggle.dataset.disable : chatToggle.dataset.enable;
    } catch {
      document.querySelector('[data-studio-state]').textContent = health.dataset.unavailable;
    } finally { button.disabled = false; }
  });
  const root = document.querySelector('[data-live-browser]');
  if (!root) return;
  const sources = root.querySelector('[data-live-sources]');
  const prepareButton = root.querySelector('[data-live-prepare]');
  const overlayPosition = root.querySelector('[data-live-position]');
  const overlaySize = root.querySelector('[data-live-size]');
  const stopButton = root.querySelector('[data-live-stop]');
  const startButton = root.querySelector('[data-live-start]');
  const updateButton = root.querySelector('[data-live-update]');
  const cancelButton = root.querySelector('[data-live-cancel]');
  const stage = root.querySelector('[data-live-stage]');
  const preview = root.querySelector('[data-live-preview]');
  const status = root.querySelector('[data-live-status]');
  const devicesFieldset = root.querySelector('[data-live-devices]');
  const cameraDevice = root.querySelector('[data-live-camera-device]');
  const micDevice = root.querySelector('[data-live-mic-device]');
  const screenAudio = root.querySelector('[data-live-screen-audio]');
  if (!sources || !prepareButton || !overlayPosition || !overlaySize || !stopButton || !startButton || !updateButton || !cancelButton || !stage || !preview || !status ||
      !devicesFieldset || !cameraDevice || !micDevice || !screenAudio) return;

  const supported = !!(window.MediaRecorder && window.WebSocket &&
    window.AudioContext && HTMLCanvasElement.prototype.captureStream &&
    navigator.mediaDevices && navigator.mediaDevices.getUserMedia);
  root.hidden = false;
  if (!supported) {
    status.textContent = root.dataset.unsupported;
    sources.disabled = prepareButton.disabled = true;
    return;
  }
  const screen = sources.querySelector('[value="screen"]');
  const camera = sources.querySelector('[value="camera"]');
  const mic = sources.querySelector('[value="mic"]');
  screen.disabled = !navigator.mediaDevices.getDisplayMedia;
  const sourceNames = new Intl.ListFormat(document.documentElement.lang || 'en');
  devicesFieldset.hidden = false;

  async function refreshDevices() {
    if (!navigator.mediaDevices.enumerateDevices) return;
    let devices;
    try { devices = await navigator.mediaDevices.enumerateDevices(); }
    catch { return; }
    function populate(select, kind, unknown) {
      const selected = select.value;
      const defaultOption = select.options[0].cloneNode(true);
      select.replaceChildren(defaultOption);
      let count = 0;
      for (const device of devices) {
        if (device.kind !== kind || !device.deviceId) continue;
        count += 1;
        select.add(new Option(device.label || `${unknown} ${count}`, device.deviceId));
      }
      if ([...select.options].some(option => option.value === selected)) select.value = selected;
    }
    const previousCamera = cameraDevice.value, previousMic = micDevice.value;
    populate(cameraDevice, 'videoinput', root.dataset.cameraUnknown);
    populate(micDevice, 'audioinput', root.dataset.micUnknown);
    if (activeScene && !pendingScene && !stopping && (!socket || recorder) &&
        (previousCamera !== cameraDevice.value || previousMic !== micDevice.value)) buttons(!!recorder);
  }
  refreshDevices();
  navigator.mediaDevices.addEventListener?.('devicechange', refreshDevices);

  let activeScene = null;
  let pendingScene = null;
  let stream = null;
  let audioContext = null;
  let destination = null;
  let frameTimer = null;
  let socket = null;
  let recorder = null;
  let sendChain = Promise.resolve();
  let stopping = false;
  let stopAck = null;

  const previewLabel = prepareButton.textContent;
  function tell(message) { status.textContent = message; }

  function selection() {
    const checked = Array.from(sources.querySelectorAll('input:checked'));
    return {
      label: sourceNames.format(checked.map(input => input.labels[0].textContent.trim())),
      screen: screen.checked,
      camera: camera.checked,
      mic: mic.checked,
      cameraId: camera.checked ? cameraDevice.value : '',
      micId: mic.checked ? micDevice.value : '',
      screenAudio: screen.checked && screenAudio.checked,
    };
  }

  // A named selection can refer to the physical device already opened by
  // getUserMedia for a system-default request.
  function matchesDevice(selectedId, requestedId, track) {
    return selectedId === requestedId || (!!selectedId && selectedId === track?.getSettings().deviceId);
  }

  function buttons(active, busy = false) {
    const config = selection();
    const empty = !(config.screen || config.camera || config.mic);
    const applied = activeScene && activeScene.config.screen === config.screen &&
      activeScene.config.camera === config.camera && activeScene.config.mic === config.mic &&
      matchesDevice(config.cameraId, activeScene.config.cameraId, activeScene.devices?.getVideoTracks()[0]) &&
      matchesDevice(config.micId, activeScene.config.micId, activeScene.devices?.getAudioTracks()[0]) &&
      activeScene.config.screenAudio === config.screenAudio;
    sources.disabled = busy;
    devicesFieldset.disabled = busy;
    cameraDevice.disabled = !config.camera;
    micDevice.disabled = !config.mic;
    screenAudio.disabled = !config.screen;
    root.querySelectorAll('[data-live-overlay]').forEach(label => {
      label.hidden = !(config.screen && config.camera);
    });
    root.querySelector('[data-live-empty]').hidden = !empty;
    cameraDevice.closest('label').hidden = !config.camera;
    micDevice.closest('label').hidden = !config.mic;
    screenAudio.closest('label').hidden = !config.screen;
    devicesFieldset.closest('details').hidden = empty;
    prepareButton.textContent = active ? root.dataset.apply : previewLabel;
    prepareButton.hidden = !active && !!stream;
    prepareButton.disabled = busy || empty || (active && applied);
    stopButton.hidden = !active;
    startButton.hidden = active || !stream || !applied;
    updateButton.hidden = active || !stream || !!applied || empty;
    updateButton.disabled = busy;
    if (!active && stream && !busy) {
      tell(empty ? '' : applied ? root.dataset.previewReady : root.dataset.previewChanged);
    }
    cancelButton.hidden = active || !stream;
    startButton.disabled = busy || !applied;
    cancelButton.disabled = busy;
  }
  function disposeScene(scene) {
    if (!scene) return;
    scene.inputs.forEach(input => input.disconnect());
    scene.streams.forEach(input => input.getTracks().forEach(track => track.stop()));
    scene.videos.forEach(video => {
      video.srcObject = null;
      video.remove();
    });
  }
  function releaseTracks() {
    disposeScene(pendingScene);
    pendingScene = null;
    disposeScene(activeScene);
    activeScene = null;
    if (stream) stream.getTracks().forEach(track => track.stop());
    clearInterval(frameTimer);
    if (audioContext) audioContext.close().catch(() => {});
    stream = audioContext = destination = null;
    preview.srcObject = null;
    preview.hidden = stage.hidden = true;
  }

  async function addSource(scene, request, videoExpected) {
    const input = await request;
    if (pendingScene !== scene) {
      input.getTracks().forEach(track => track.stop());
      return;
    }
    scene.streams.push(input);
    for (const track of input.getTracks()) {
      track.addEventListener('ended', () => {
        if (pendingScene === scene && activeScene) {
          disposeScene(scene);
          pendingScene = null;
          tell(root.dataset.switchFailed + ' ' + root.dataset.interrupted);
          buttons(true);
        } else if (activeScene === scene || pendingScene === scene) {
          stop();
          tell(root.dataset.interrupted);
        }
      }, {once: true});
    }
    if (!videoExpected) return input;
    const [track] = input.getVideoTracks();
    if (!track) throw new Error(root.dataset.deviceUnavailable);
    const video = document.createElement('video');
    video.muted = true;
    video.playsInline = true;
    video.srcObject = new MediaStream([track]);
    scene.videos.push(video);
    // WebKit needs an on-page rendering surface to deliver the first frame.
    // The composited preview covers these inputs once it is ready.
    video.setAttribute('aria-hidden', 'true');
    stage.prepend(video);
    stage.hidden = false;
    stage.scrollIntoView({block: 'nearest', behavior: 'instant'});
    let deadline;
    try {
      await Promise.race([video.play(), new Promise((_, reject) => {
        deadline = setTimeout(() => reject(new Error(root.dataset.deviceBusy)), 10000);
      })]);
    } finally {
      clearTimeout(deadline);
    }
    return input;
  }

  async function capture(scene) {
    const config = scene.config;
    // The display chooser requires transient activation. Open it directly from
    // the button gesture, before waiting for device permissions or playback.
    if (config.screen) {
      await addSource(scene, navigator.mediaDevices.getDisplayMedia({
        video: {frameRate: 30}, audio: config.screenAudio,
      }), true);
    }
    if (pendingScene === scene && (config.camera || config.mic)) {
      scene.devices = await addSource(scene, navigator.mediaDevices.getUserMedia({
        video: config.camera && {
          width: {ideal: 1280}, height: {ideal: 720}, frameRate: {ideal: 30},
          ...(config.cameraId ? {deviceId: {exact: config.cameraId}} : {}),
        },
        audio: config.mic && (config.micId ? {deviceId: {exact: config.micId}} : true),
      }), config.camera);
    }
  }

  function drawFrame(context, canvas) {
    const {width, height} = canvas;
    context.fillStyle = '#101318';
    context.fillRect(0, 0, width, height);
    for (const [index, video] of activeScene.videos.entries()) {
      if (!video.videoWidth || video.readyState < HTMLMediaElement.HAVE_CURRENT_DATA) continue;
      const fraction = index === 0 ? 1 : Number(overlaySize.value) / 100;
      const scale = fraction * Math.min(width / video.videoWidth, height / video.videoHeight);
      const frameWidth = video.videoWidth * scale;
      const frameHeight = video.videoHeight * scale;
      const padding = Math.round(width * 0.02);
      const x = index === 0 ? (width - frameWidth) / 2 :
        overlayPosition.value.endsWith('left') ? padding : width - frameWidth - padding;
      const y = index === 0 ? (height - frameHeight) / 2 :
        overlayPosition.value.startsWith('top') ? padding : height - frameHeight - padding;
      context.drawImage(video, x, y, frameWidth, frameHeight);
    }
    // Microphone-only broadcasts use a level meter as the HLS video track.
    if (activeScene.meter) {
      activeScene.meter.getByteTimeDomainData(activeScene.samples);
      const peak = activeScene.samples.reduce((p, sample) => Math.max(p, Math.abs(sample - 128)), 0);
      context.fillStyle = '#303945';
      context.fillRect(width * .1, height * .48, width * .8, height * .04);
      context.fillStyle = '#80a5ff';
      context.fillRect(width * .1, height * .48, width * .8 * peak / 128, height * .04);
    }
  }

  function setupOutput(scene) {
    const first = scene.videos[0];
    const width = first?.videoWidth || 640, height = first?.videoHeight || 360;
    const scale = Math.min(1, 1280 / width, 720 / height);
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(2, 2 * Math.round(width * scale / 2));
    canvas.height = Math.max(2, 2 * Math.round(height * scale / 2));
    const context = canvas.getContext('2d', {alpha: false});
    if (!context) throw new Error(root.dataset.unsupported);
    destination = audioContext.createMediaStreamDestination();
    // Keep both recorder tracks stable across source changes, including
    // screen captures with no audio and microphones with no camera.
    const silence = audioContext.createConstantSource();
    silence.offset.value = 0;
    silence.connect(destination);
    silence.start();
    stream = new MediaStream([
      ...canvas.captureStream(30).getVideoTracks(),
      ...destination.stream.getAudioTracks(),
    ]);
    frameTimer = setInterval(() => drawFrame(context, canvas), 1000 / 30);
  }

  async function prepare() {
    const live = !!recorder;
    if (pendingScene) return;
    if (!live) releaseTracks();
    stopping = false;
    const scene = {config: selection(), streams: [], videos: [], inputs: []};
    pendingScene = scene;
    buttons(live, true);
    tell(live ? root.dataset.switching : root.dataset.requesting);
    let audioDeadline;
    try {
      if (!live) audioContext = new AudioContext();
      // Resume inside the trusted gesture, before the capture dialog consumes
      // activation. Observe rejection even if the user keeps the dialog open.
      const resumed = audioContext.resume().then(() => true, () => false);
      await capture(scene);
      if (pendingScene !== scene) return;
      const ready = await Promise.race([resumed, new Promise(resolve => {
        audioDeadline = setTimeout(() => resolve(false), 5000);
      })]);
      if (pendingScene !== scene) return;
      if (!ready) throw new Error(root.dataset.audioUnavailable);
      if (!live) setupOutput(scene);
      for (const input of scene.streams) {
        for (const track of input.getAudioTracks()) {
          const node = audioContext.createMediaStreamSource(new MediaStream([track]));
          scene.inputs.push(node);
          node.connect(destination);
          if (!scene.videos.length) {
            scene.meter = audioContext.createAnalyser();
            scene.meter.fftSize = 256;
            scene.samples = new Uint8Array(scene.meter.fftSize);
            node.connect(scene.meter);
          }
        }
      }
      if (!chosenMime(stream)) throw new Error(root.dataset.unsupported);
      disposeScene(activeScene);
      activeScene = scene;
      pendingScene = null;
      refreshDevices();
      if (!live) {
        preview.srcObject = stream;
        preview.hidden = stage.hidden = false;
        preview.play().catch(() => {});
      }
      if (live) tell(onAir());
      buttons(live);
      (live ? stopButton : startButton).focus();
    } catch (error) {
      if (pendingScene !== scene) return;
      disposeScene(scene);
      pendingScene = null;
      if (!live) releaseTracks();
      const message = scene.config.label + ". " + captureError(error);
      tell(live ? root.dataset.switchFailed + ' ' + message : message);
      buttons(live);
      prepareButton.focus();
    } finally {
      clearTimeout(audioDeadline);
    }
  }
  function onAir() { return root.dataset.onAir + ' ' + activeScene.config.label; }
  function chosenMime(captured) {
    // The output normally has a stable audio track, including for a silent
    // screen. Retain a video-only fallback for a browser without that track.
    const hasAudio = captured.getAudioTracks().length > 0;
    const candidates = hasAudio ? [
      'video/webm;codecs=vp8,opus', 'video/webm;codecs=vp8', 'video/webm',
      'video/mp4;codecs=avc1.42E01E,mp4a.40.2', 'video/mp4',
    ] : [
      'video/webm;codecs=vp8', 'video/webm',
      'video/mp4;codecs=avc1.42E01E', 'video/mp4',
    ];
    return candidates.find(type => MediaRecorder.isTypeSupported(type));
  }

  function connect(mime) {
    return new Promise((resolve, reject) => {
      const protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
      const url = `${protocol}//${location.host}/web/videos/live/${root.dataset.statusId}/publish`;
      const connection = new WebSocket(url);
      socket = connection;
      let settled = false;
      let ready = false;
      const timeout = setTimeout(() => fail(new Error(root.dataset.startTimeout)), 15000);
      function fail(error) {
        if (settled) return;
        settled = true;
        clearTimeout(timeout);
        connection.close();
        reject(error);
      }
      connection.onopen = () => {
        if (!settled) connection.send(JSON.stringify({ csrf: root.dataset.csrf, mime }));
      };
      connection.onmessage = event => {
        if (socket !== connection) return;
        let result;
        try { result = JSON.parse(event.data); } catch { result = {}; }
        if (result.ready) {
          if (settled) return;
          settled = true;
          ready = true;
          clearTimeout(timeout);
          resolve();
        }
        else if (result.stopped && stopAck) stopAck(true);
        else if (result.error) {
          if (!settled) fail(new Error(result.error));
          else if (socket === connection && ready && !stopping) { tell(result.error); stop(); }
        }
      };
      connection.onerror = () => {
        if (!settled) fail(new Error(root.dataset.startError));
        else if (socket === connection && ready && !stopping) { tell(root.dataset.connectionError); stop(); }
      };
      connection.onclose = () => {
        if (socket === connection && stopAck) stopAck(false);
        if (!settled) fail(new Error(root.dataset.startError));
        else if (socket === connection && ready && !stopping) { tell(root.dataset.connectionError); stop(); }
      };
    });
  }

  function captureError(error) {
    switch (error?.name) {
      case 'NotAllowedError':
      case 'SecurityError': return root.dataset.permissionDenied;
      case 'NotFoundError':
      case 'OverconstrainedError': return root.dataset.deviceUnavailable;
      case 'NotReadableError': return root.dataset.deviceBusy;
      case 'AbortError': return [root.dataset.interrupted, error.message].filter(Boolean).join(' ');
      default: return error?.message || root.dataset.startError;
    }
  }

  async function start() {
    if (!stream || socket || recorder) return;
    buttons(false, true);
    tell(root.dataset.starting);
    stopping = false;
    try {
      const mime = chosenMime(stream);
      await connect(mime);
      if (!socket || socket.readyState !== WebSocket.OPEN || stopping) {
        throw new Error(root.dataset.connectionError);
      }
      recorder = new MediaRecorder(stream, { mimeType: mime, videoBitsPerSecond: 2500000 });
      sendChain = Promise.resolve();
      recorder.ondataavailable = event => {
        if (!event.data.size) return;
        // Blob reads may finish out of order. Keep the bytes and their WebM /
        // fMP4 headers in recorder order, with a bounded socket backlog.
        sendChain = sendChain.then(async () => {
          if (!socket || socket.readyState !== WebSocket.OPEN) return;
          const bytes = await event.data.arrayBuffer();
          if (socket.bufferedAmount + bytes.byteLength > 8 * 1024 * 1024) {
            tell(root.dataset.slowConnection);
            stop();
            return;
          }
          socket.send(bytes);
        }).catch(() => { tell(root.dataset.connectionError); stop(); });
      };
      recorder.onstop = async () => {
        await sendChain;
        let acknowledged = false;
        if (socket && socket.readyState === WebSocket.OPEN) {
          acknowledged = await new Promise(resolve => {
            const timeout = setTimeout(() => {
              stopAck = null;
              resolve(false);
            }, 30000);
            stopAck = accepted => {
              clearTimeout(timeout);
              stopAck = null;
              resolve(accepted);
            };
            try { socket.send('stop'); } catch { stopAck(false); }
          });
        }
        if (socket) socket.close();
        socket = null;
        recorder = null;
        releaseTracks();
        buttons(false);
        stopButton.disabled = false;
        if (status.textContent.startsWith(root.dataset.onAir) ||
            status.textContent === root.dataset.stopping ||
            status.textContent === root.dataset.switching ||
            status.textContent.startsWith(root.dataset.switchFailed)) {
          tell(acknowledged ? root.dataset.stopped : root.dataset.connectionError);
        }
      };
      recorder.start(1000);
      buttons(true);
      tell(onAir());
    } catch (error) {
      if (socket) socket.close();
      socket = null;
      recorder = null;
      releaseTracks();
      buttons(false);
      tell(error.message || root.dataset.startError);
    }
  }

  function stop() {
    if (stopping) return;
    stopping = true;
    stopButton.disabled = true;
    if (recorder && recorder.state !== 'inactive') {
      recorder.stop();
      // Final buffered recorder data still flushes over sendChain. Hardware
      // capture must not remain active while waiting for the server's ACK.
      buttons(true, true);
      releaseTracks();
      if (status.textContent.startsWith(root.dataset.onAir) ||
          status.textContent === root.dataset.switching ||
          status.textContent.startsWith(root.dataset.switchFailed)) tell(root.dataset.stopping);
    }
    else {
      if (socket) socket.close();
      socket = null;
      releaseTracks();
      buttons(false);
      stopButton.disabled = false;
      if (status.textContent === root.dataset.previewReady) tell(root.dataset.previewCancelled);
    }
  }

  root.addEventListener('change', () => buttons(!!recorder, !!pendingScene));
  buttons(false);
  prepareButton.addEventListener('click', prepare);
  updateButton.addEventListener('click', prepare);
  startButton.addEventListener('click', start);
  cancelButton.addEventListener('click', () => { stop(); tell(root.dataset.previewCancelled); prepareButton.focus(); });
  stopButton.addEventListener('click', stop);
  window.addEventListener('pagehide', stop);
})();
