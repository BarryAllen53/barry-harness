(() => {
  const queue = new Set();
  let worker;
  let active;
  let timer;

  function stop() {
    worker?.terminate();
    worker = undefined;
    finish(null);
  }

  function finish(result) {
    clearTimeout(timer);
    const job = active;
    active = undefined;
    if (result && job.element.isConnected && job.version === job.element.version) {
      job.element.paint(result);
    }
    next();
  }

  function next() {
    if (active) return;
    clearTimeout(timer);
    const element = queue.values().next().value;
    if (!element) {
      timer = setTimeout(() => {
        worker?.terminate();
        worker = undefined;
      }, 60000);
      return;
    }
    queue.delete(element);
    active = { element, version: element.version };
    try {
      if (!worker) {
        worker = new Worker("/syntax/worker.js");
        worker.onmessage = event => finish(event.data);
        worker.onerror = stop;
      }
      timer = setTimeout(stop, 2500);
      worker.postMessage({ source: element.textContent, language: element.language });
    } catch {
      queueMicrotask(stop);
    }
  }

  const colors = new Map([
    ["keyword", "accent"], ["selector-tag", "accent"], ["tag", "accent"],
    ["string", "success"], ["regexp", "success"], ["literal", "danger"],
    ["number", "danger"], ["comment", "text-muted"], ["meta", "text-muted"],
    ["title", "warning"], ["attr", "accent"], ["name", "accent"],
    ["type", "warning"], ["built_in", "warning"], ["variable", "warning"],
    ["addition", "success"], ["deletion", "danger"]
  ]);

  customElements.define("syntax-code", class extends HTMLElement {
    version = 0;
    observer = new MutationObserver(() => this.refresh());

    connectedCallback() {
      this.observer.observe(this, {
        childList: true, subtree: true, characterData: true, attributeFilter: ["data-language"]
      });
      this.refresh();
    }

    disconnectedCallback() {
      this.observer.disconnect();
      this.cancel();
    }

    cancel() {
      this.version++;
      clearTimeout(this.delay);
      queue.delete(this);
    }

    refresh() {
      this.cancel();
      this.label = this.closest(".markdown-code")?.querySelector(".markdown-toolbar span");
      this.label?.removeAttribute("data-detected");
      this.shadowRoot?.replaceChildren(document.createElement("slot"));
      this.language = this.dataset.language?.toLowerCase() || "code";
      const size = this.textContent.length;
      if (!size || size > (this.language === "code" ? 8192 : 65536)) return;
      if (["txt", "text", "plain", "plaintext"].includes(this.language)) return;
      this.delay = setTimeout(() => {
        queue.add(this);
        next();
      }, 180);
    }

    paint({ tokens, language }) {
      const fragment = document.createDocumentFragment();
      for (const [scope, text] of tokens) {
        const color = colors.get(scope);
        if (!color) {
          fragment.append(text);
          continue;
        }
        const span = document.createElement("span");
        span.style.color = "var(--color-" + color + ")";
        span.textContent = text;
        fragment.append(span);
      }
      if (fragment.textContent !== this.textContent) return;
      const root = this.shadowRoot || this.attachShadow({ mode: "open" });
      root.replaceChildren(fragment);
      if (this.language === "code" && language && this.label) {
        this.label.dataset.detected = language;
      }
    }
  });
})();
