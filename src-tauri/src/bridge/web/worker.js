"use strict";
// Charon: put before a console page's worker script. The page builds wss:// addresses
// from its own host name; Charon's loopback proxy speaks plain ws:// to the page.
(function (scope) {
  var Native = scope.WebSocket;
  if (!Native || Native.__charon) return;
  var Wrapped = new Proxy(Native, {
    construct: function (target, args) {
      var a = Array.prototype.slice.call(args);
      a[0] = String(a[0]).replace(/^wss:/i, "ws:");
      return Reflect.construct(target, a);
    },
    get: function (target, key) { return key === "__charon" ? true : target[key]; },
  });
  scope.WebSocket = Wrapped;
})(self);
