(function () {
  "use strict";

  function idle() {
    window.__bhRemoteBoot = function () {
      return Promise.resolve(false);
    };
  }

  if (window.__TAURI_INTERNALS__) {
    idle();
    return;
  }
  if (location.protocol !== "http:" && location.protocol !== "https:") {
    idle();
    return;
  }

  var CODE_MAP = {
    unauthorized: "auth_missing",
    rate_limited: "rate_limited",
    no_password: "internal",
    unavailable: "internal",
    network: "network_unreachable",
  };

  function normalizeError(raw) {
    var source = raw && typeof raw === "object" ? raw : {};
    var message =
      typeof source.message === "string" && source.message
        ? source.message
        : "The request could not be completed.";
    var mapped = CODE_MAP[source.code] || source.code || "internal";
    return {
      code: mapped,
      message: message,
      retryable: !!source.retryable,
      user_action: source.user_action === undefined ? null : source.user_action,
      request_id: source.request_id === undefined ? null : source.request_id,
      correlation_id: source.correlation_id || "remote",
    };
  }

  async function readJson(response) {
    try {
      return await response.json();
    } catch (error) {
      return null;
    }
  }

  async function postJson(url, body) {
    var response;
    try {
      response = await fetch(url, {
        method: "POST",
        credentials: "same-origin",
        cache: "no-store",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(body || {}),
      });
    } catch (error) {
      throw normalizeError({ code: "network", message: "The Barry server could not be reached." });
    }
    var data = await readJson(response);
    if (!response.ok) {
      throw normalizeError(data && data.error ? data.error : { code: "internal" });
    }
    return data || {};
  }

  var overlays = [];
  function closeLoginOverlays() {
    while (overlays.length) {
      var node = overlays.pop();
      if (node && node.parentNode) node.parentNode.removeChild(node);
    }
  }

  var pendingLogin = null;
  function showLogin(username) {
    closeLoginOverlays();
    return new Promise(function (resolve) {
      pendingLogin = resolve;
      var overlay = document.createElement("div");
      overlay.className = "remote-login";

      var card = document.createElement("form");
      card.className = "remote-login-card";
      card.setAttribute("novalidate", "");

      var title = document.createElement("h1");
      title.className = "remote-login-title";
      title.textContent = "Barry Harness";

      var lead = document.createElement("p");
      lead.className = "remote-login-lead";
      lead.textContent = "Sign in to control this computer from your browser.";

      var userLabel = document.createElement("label");
      userLabel.className = "remote-login-field";
      var userText = document.createElement("span");
      userText.textContent = "User name";
      var userInput = document.createElement("input");
      userInput.type = "text";
      userInput.name = "username";
      userInput.autocomplete = "username";
      userInput.spellcheck = false;
      userInput.autocapitalize = "none";
      userInput.value = username || "";
      userLabel.appendChild(userText);
      userLabel.appendChild(userInput);

      var passLabel = document.createElement("label");
      passLabel.className = "remote-login-field";
      var passText = document.createElement("span");
      passText.textContent = "Password";
      var passInput = document.createElement("input");
      passInput.type = "password";
      passInput.name = "password";
      passInput.autocomplete = "current-password";
      passLabel.appendChild(passText);
      passLabel.appendChild(passInput);

      var rememberLabel = document.createElement("label");
      rememberLabel.className = "remote-login-remember";
      var rememberInput = document.createElement("input");
      rememberInput.type = "checkbox";
      rememberInput.name = "remember";
      var rememberText = document.createElement("span");
      rememberText.textContent = "Stay signed in on this device";
      rememberLabel.appendChild(rememberInput);
      rememberLabel.appendChild(rememberText);

      var errorLine = document.createElement("p");
      errorLine.className = "remote-login-error";
      errorLine.setAttribute("role", "alert");

      var submit = document.createElement("button");
      submit.type = "submit";
      submit.className = "remote-login-submit";
      submit.textContent = "Sign in";

      card.appendChild(title);
      card.appendChild(lead);
      card.appendChild(userLabel);
      card.appendChild(passLabel);
      card.appendChild(rememberLabel);
      card.appendChild(errorLine);
      card.appendChild(submit);

      var qr = document.createElement("img");
      qr.className = "remote-login-qr";
      qr.src = "/api/remote/qr.svg";
      qr.alt = "QR code for this sign-in page";
      qr.width = 160;
      qr.height = 160;

      var qrHint = document.createElement("p");
      qrHint.className = "remote-login-qr-hint";
      qrHint.textContent = "Scan this code with your phone's camera to open this sign-in page on the phone.";

      card.appendChild(qr);
      card.appendChild(qrHint);
      overlay.appendChild(card);
      overlays.push(overlay);
      document.body.appendChild(overlay);

      card.addEventListener("submit", async function (event) {
        event.preventDefault();
        errorLine.textContent = "";
        var name = userInput.value.trim();
        var password = passInput.value;
        if (!name || !password) {
          errorLine.textContent = "Type your user name and password.";
          return;
        }
        submit.disabled = true;
        submit.textContent = "Signing in...";
        try {
          await postJson("/api/remote/login", {
            username: name,
            password: password,
            remember: rememberInput.checked,
          });
          var done = pendingLogin;
          pendingLogin = null;
          closeLoginOverlays();
          if (done) done();
        } catch (error) {
          errorLine.textContent =
            error && error.message ? error.message : "Sign in failed. Try again.";
          submit.disabled = false;
          submit.textContent = "Sign in";
          passInput.select();
        }
      });

      if (userInput.value) {
        passInput.focus();
      } else {
        userInput.focus();
      }
    });
  }

  function installBridge() {
    var callbacks = new Map();
    var nextCallback = 1;
    var eventListeners = new Map();
    var channelHandlers = new Map();
    var source = null;

    function call(handlerId, payload) {
      var entry = callbacks.get(handlerId);
      if (!entry) return;
      if (entry.once) callbacks.delete(handlerId);
      try {
        entry.callback(payload);
      } catch (error) {
        console.error(error);
      }
    }

    function ensureEvents() {
      if (source) return;
      source = new EventSource("/api/events");
    }

    function subscribe(eventName, handlerId) {
      ensureEvents();
      var listeners = eventListeners.get(eventName);
      if (!listeners) {
        listeners = new Set();
        eventListeners.set(eventName, listeners);
        source.addEventListener(eventName, function (message) {
          var payload = null;
          try {
            payload = JSON.parse(message.data);
          } catch (error) {
            return;
          }
          var current = eventListeners.get(eventName);
          if (!current) return;
          Array.from(current).forEach(function (id) {
            call(id, payload);
          });
        });
      }
      listeners.add(handlerId);
    }

    function unsubscribe(eventName, handlerId) {
      var listeners = eventListeners.get(eventName);
      if (listeners) listeners.delete(handlerId);
    }

    async function streamPrompt(args) {
      var channelId = NaN;
      var rawChannel =
        typeof args.onFrame === "string"
          ? args.onFrame
          : typeof args.on_frame === "string"
            ? args.on_frame
            : "";
      if (rawChannel.indexOf("__CHANNEL__:") === 0) {
        channelId = Number(rawChannel.slice("__CHANNEL__:".length));
      }
      var response;
      try {
        response = await fetch("/api/send_prompt", {
          method: "POST",
          credentials: "same-origin",
          cache: "no-store",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            session: args.session,
            prompt: args.prompt,
            attachments: args.attachments || [],
          }),
        });
      } catch (error) {
        throw normalizeError({ code: "network" });
      }
      if (!response.ok) {
        var data = await readJson(response);
        if (response.status === 401) {
          showLogin("");
        }
        throw normalizeError(data && data.error ? data.error : { code: "internal" });
      }
      channelHandlers.set(channelId, true);
      var reader = response.body.getReader();
      var decoder = new TextDecoder();
      var buffer = "";
      var failure = null;
      function dispatchLine(line) {
        var text = line.trim();
        if (!text) return;
        var packet;
        try {
          packet = JSON.parse(text);
        } catch (error) {
          return;
        }
        if (packet.error) failure = packet.error;
        var frame = { index: packet.index, end: !!packet.end };
        if (packet.message !== undefined && packet.message !== null) {
          frame.message = packet.message;
        }
        call(channelId, frame);
      }
      for (;;) {
        var chunk = await reader.read();
        if (chunk.done) break;
        buffer += decoder.decode(chunk.value, { stream: true });
        var newline = buffer.indexOf("\n");
        while (newline >= 0) {
          dispatchLine(buffer.slice(0, newline));
          buffer = buffer.slice(newline + 1);
          newline = buffer.indexOf("\n");
        }
      }
      buffer += decoder.decode();
      if (buffer) dispatchLine(buffer);
      channelHandlers.delete(channelId);
      if (failure) throw normalizeError(failure);
      return null;
    }

    async function invoke(command, args) {
      var payload = args && typeof args === "object" ? args : {};
      if (command === "plugin:event|listen") {
        subscribe(payload.event, payload.handler);
        return payload.handler;
      }
      if (command === "plugin:event|unlisten") {
        unsubscribe(payload.event, payload.eventId ?? payload.handler);
        return null;
      }
      if (command === "send_prompt") {
        return streamPrompt(payload);
      }
      var response;
      try {
        response = await fetch("/api/invoke", {
          method: "POST",
          credentials: "same-origin",
          cache: "no-store",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ command: command, args: payload }),
        });
      } catch (error) {
        throw normalizeError({ code: "network" });
      }
      var data = await readJson(response);
      if (!response.ok) {
        if (response.status === 401) {
          showLogin("");
        }
        throw normalizeError(data && data.error ? data.error : { code: "internal" });
      }
      return data && Object.prototype.hasOwnProperty.call(data, "value") ? data.value : null;
    }

    var bridge = {
      invoke: invoke,
      transformCallback: function (callback, once) {
        var id = nextCallback++;
        callbacks.set(id, { callback: callback, once: !!once });
        return id;
      },
      unregisterCallback: function (id) {
        callbacks.delete(id);
      },
      convertFileSrc: function (path) {
        return path;
      },
    };
    window.__TAURI_INTERNALS__ = bridge;
    window.__BH_REMOTE__ = true;
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: function (eventName, eventId) {
        unsubscribe(eventName, eventId);
      },
    };
  }

  window.__bhRemoteBoot = async function () {
    var info;
    try {
      var response = await fetch("/api/remote/session", {
        credentials: "same-origin",
        cache: "no-store",
      });
      if (!response.ok) return false;
      info = await response.json();
    } catch (error) {
      return false;
    }
    if (!info || typeof info.authenticated !== "boolean") return false;

    var params = new URLSearchParams(location.search);
    var pairToken = params.get("pair");
    if (pairToken) {
      try {
        await postJson("/api/remote/pair", { token: pairToken, remember: true });
        info.authenticated = true;
      } catch (error) {
      }
      try {
        params.delete("pair");
        var query = params.toString();
        history.replaceState(null, "", location.pathname + (query ? "?" + query : "") + location.hash);
      } catch (error) {
      }
    }

    if (!info.authenticated) {
      await showLogin(info.username || "");
    }
    installBridge();
    return true;
  };
})();
