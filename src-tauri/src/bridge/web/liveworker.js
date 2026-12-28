"use strict";
// The made-up page's worker: opens the socket and passes keys on. "stall" keeps it busy,
// as decoding a big picture does.
var ws;
onmessage = function (e) {
  var m = e.data;
  if (m.func === "open") {
    ws = new WebSocket("wss://" + m.host + "/wss/ircport");
    ws.binaryType = "arraybuffer";
    ws.onopen = function () {
      var h = new Uint8Array(54);
      for (var i = 0; i < m.key.length; i++) h[22 + i] = m.key.charCodeAt(i);
      ws.send(h);
      postMessage("socket open");
    };
    ws.onclose = function () { postMessage("socket closed"); };
  } else if (m.func === "send") ws.send(new Uint8Array(m.bytes));
  else if (m.func === "stall") { var t = Date.now() + m.ms; while (Date.now() < t); }
};
