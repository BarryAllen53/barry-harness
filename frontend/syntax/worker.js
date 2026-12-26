importScripts("highlight.min.js");

self.onmessage = ({ data: { source, language } }) => {
  try {
    const result = language === "code"
      ? hljs.highlightAuto(source, [
          "python", "javascript", "typescript", "rust", "bash", "c", "cpp", "csharp",
          "java", "xml", "css", "sql", "ruby", "php", "go", "kotlin", "swift", "json",
          "yaml", "powershell", "lua", "scala", "dart", "r", "diff", "dockerfile"
        ])
      : hljs.getLanguage(language) && hljs.highlight(source, { language });
    if (!result || (language === "code" && result.relevance < 3)) {
      self.postMessage(null);
      return;
    }
    const tokens = [];
    const visit = (node, parent) => {
      if (typeof node === "string") {
        tokens.push([parent, node]);
      } else {
        const scope = node.scope?.split(".")[0] || parent;
        for (const child of node.children) visit(child, scope);
      }
    };
    visit(result._emitter.rootNode, "");
    self.postMessage(tokens.length <= 12000 ? { tokens, language: result.language } : null);
  } catch {
    self.postMessage(null);
  }
};
