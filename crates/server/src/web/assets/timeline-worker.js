"use strict";

// A document-owned socket can veto Firefox's back/forward cache *before*
// pagehide runs. A SharedWorker has its own lifetime. Give each active page
// its own port and authenticated upgrade so a changed cookie never inherits
// an older tab's authority. All columns on the port use that one connection.
self.onconnect = ({ ports: [port] }) => {
  let socket;
  function close() {
    socket?.close();
    port.close();
  }
  port.addEventListener("close", () => socket?.close());
  port.onmessageerror = close;
  port.onmessage = ({ data }) => {
    if (data === null) { close(); return; }
    if (socket) {
      if (socket.readyState === WebSocket.OPEN) socket.send(data);
      return;
    }
    if (!/^\d+$/.test(data)) { close(); return; }
    const url = new URL("/api/v1/streaming", self.location.href);
    url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
    url.searchParams.set("web_viewer", data);
    socket = new WebSocket(url);
    socket.onopen = () => port.postMessage({ type: "open" });
    socket.onmessage = event => port.postMessage({ type: "message", data: event.data });
    socket.onclose = () => {
      port.postMessage({ type: "close" });
      port.close();
    };
  };
};
