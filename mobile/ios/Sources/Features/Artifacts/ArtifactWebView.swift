import SwiftUI
import UIKit
import WebKit

/// Offline Markdown renderer backed by WKWebView with Kumu theme sync,
/// adjustable font size, code-block copy bridge, and external-link protection.
struct MarkdownWebView: UIViewRepresentable {
    let markdown: String
    let fontSize: Double
    let isDark: Bool
    let baseOrigin: (url: URL, cookieName: String, cookieToken: String, cookiePath: String, secure: Bool)?
    let onCopyCode: (String) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(onCopyCode: onCopyCode)
    }

    func makeUIView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.userContentController.add(context.coordinator, name: "kumuCopy")

        let webView = WKWebView(frame: .zero, configuration: config)
        webView.navigationDelegate = context.coordinator
        webView.isOpaque = false
        webView.backgroundColor = .clear
        webView.scrollView.backgroundColor = .clear
        return webView
    }

    func updateUIView(_ webView: WKWebView, context: Context) {
        let key = "\(markdown.hashValue)-\(Int(fontSize))-\(isDark)-\(baseOrigin?.url.absoluteString ?? "")-\(baseOrigin?.cookieToken ?? "")"
        guard context.coordinator.lastRenderKey != key else { return }
        context.coordinator.lastRenderKey = key
        context.coordinator.allowedOriginHost = baseOrigin?.url.host
        context.coordinator.allowedOriginPort = baseOrigin?.url.port

        let html = Self.buildHtml(markdown: markdown, fontSize: fontSize, isDark: isDark)

        if let baseOrigin {
            var cookieProps: [HTTPCookiePropertyKey: Any] = [
                .domain: baseOrigin.url.host ?? "127.0.0.1",
                .path: baseOrigin.cookiePath,
                .name: baseOrigin.cookieName,
                .value: baseOrigin.cookieToken,
                .maximumAge: "3600",
            ]
            if baseOrigin.secure || baseOrigin.url.scheme?.lowercased() == "https" {
                cookieProps[.secure] = "TRUE"
            }
            if let cookie = HTTPCookie(properties: cookieProps) {
                webView.configuration.websiteDataStore.httpCookieStore.setCookie(cookie) {
                    webView.loadHTMLString(html, baseURL: baseOrigin.url)
                }
                return
            }
        }
        webView.loadHTMLString(html, baseURL: baseOrigin?.url)
    }

    static func dismantleUIView(_ uiView: WKWebView, coordinator: Coordinator) {
        uiView.configuration.userContentController.removeScriptMessageHandler(forName: "kumuCopy")
    }

    final class Coordinator: NSObject, WKNavigationDelegate, WKScriptMessageHandler {
        let onCopyCode: (String) -> Void
        var lastRenderKey: String?
        var allowedOriginHost: String?
        var allowedOriginPort: Int?

        init(onCopyCode: @escaping (String) -> Void) {
            self.onCopyCode = onCopyCode
        }

        func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
            if message.name == "kumuCopy", let text = message.body as? String {
                UIPasteboard.general.string = text
                onCopyCode(text)
            }
        }

        func webView(
            _ webView: WKWebView,
            decidePolicyFor navigationAction: WKNavigationAction,
            decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
        ) {
            guard navigationAction.navigationType == .linkActivated,
                  let url = navigationAction.request.url else {
                decisionHandler(.allow)
                return
            }
            if let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https" {
                UIApplication.shared.open(url)
            }
            decisionHandler(.cancel)
        }
    }

    private static func buildHtml(markdown: String, fontSize: Double, isDark: Bool) -> String {
        let encoded = (try? JSONEncoder().encode(markdown))
            .flatMap { String(data: $0, encoding: .utf8) } ?? "\"\""
        let bg = isDark ? "#22252B" : "#FFFFFF"
        let surface2 = isDark ? "#2C313B" : "#F3F3F1"
        let border = isDark ? "#363B46" : "#E4E4E1"
        let text = isDark ? "#E6E8EC" : "#1C1C1E"
        let muted = isDark ? "#9AA0AC" : "#6E6E73"
        let accent = isDark ? "#62ADEF" : "#5570E0"
        let accentSoft = isDark ? "rgba(98,173,239,0.14)" : "rgba(85,112,224,0.10)"

        return """
        <!DOCTYPE html>
        <html>
        <head>
        <meta charset="utf-8">
        <meta name="viewport" content="width=device-width, initial-scale=1, maximum-scale=3">
        <style>
          :root {
            --bg: \(bg); --s2: \(surface2); --bd: \(border);
            --fg: \(text); --muted: \(muted); --accent: \(accent); --accent-soft: \(accentSoft);
          }
          * { box-sizing: border-box; }
          body {
            margin: 0; padding: 16px 18px 44px;
            background: var(--bg); color: var(--fg);
            font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", sans-serif;
            font-size: \(fontSize)px; line-height: 1.68;
            word-wrap: break-word;
          }
          h1, h2, h3, h4 { line-height: 1.3; margin: 1.2em 0 0.5em; letter-spacing: -0.02em; }
          h1 { font-size: 1.45em; margin-top: 0; }
          h2 { font-size: 1.2em; padding-bottom: 5px; border-bottom: 1px solid var(--bd); }
          h3 { font-size: 1.06em; }
          p { margin: 0.7em 0; }
          a { color: var(--accent); text-decoration: none; }
          blockquote {
            margin: 0.9em 0; padding: 8px 12px;
            border-left: 3px solid var(--accent); background: var(--accent-soft);
            border-radius: 0 8px 8px 0; color: var(--fg);
          }
          ul, ol { padding-left: 1.4em; margin: 0.6em 0; }
          li { margin: 0.25em 0; }
          hr { border: none; border-top: 1px solid var(--bd); margin: 1.4em 0; }
          code {
            font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
            font-size: 0.88em; background: var(--s2);
            padding: 1.5px 5px; border-radius: 5px;
          }
          .code-wrap { position: relative; margin: 0.9em 0; }
          pre {
            margin: 0; padding: 12px; background: var(--s2);
            border: 1px solid var(--bd); border-radius: 10px;
            overflow-x: auto; -webkit-overflow-scrolling: touch;
            font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
            font-size: 0.84em; line-height: 1.52;
          }
          pre code { background: none; padding: 0; font-size: 1em; }
          .copy-btn {
            position: absolute; top: 8px; right: 8px;
            border: 1px solid var(--bd); background: var(--bg); color: var(--muted);
            font-size: 11px; padding: 3px 8px; border-radius: 6px;
          }
          .table-wrap { overflow-x: auto; margin: 0.9em 0; }
          table { width: 100%; border-collapse: collapse; font-size: 0.9em; }
          th, td { border: 1px solid var(--bd); padding: 6px 9px; text-align: left; }
          th { background: var(--s2); font-weight: 600; }
          img { max-width: 100%; height: auto; border-radius: 8px; }
        </style>
        </head>
        <body>
        <div id="root"></div>
        <script>
        const src = \(encoded);
        function esc(s) {
          return s.replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;');
        }
        function inlineMd(s) {
          let out = esc(s);
          out = out.replace(/`([^`]+)`/g, '<code>$1</code>');
          out = out.replace(/!\\[([^\\]]*)\\]\\(([^)]+)\\)/g, '<img alt="$1" src="$2">');
          out = out.replace(/\\[([^\\]]+)\\]\\((https?:\\/\\/[^)]+)\\)/g, '<a href="$2">$1</a>');
          out = out.replace(/\\*\\*([^*]+)\\*\\*/g, '<strong>$1</strong>');
          out = out.replace(/\\*([^*]+)\\*/g, '<em>$1</em>');
          return out;
        }
        function renderMd(md) {
          const lines = md.replace(/\\r\\n/g, '\\n').split('\\n');
          let html = [];
          let i = 0;
          const codes = [];
          while (i < lines.length) {
            const line = lines[i];
            const fence = line.match(/^```(\\w*)/);
            if (fence) {
              let buf = [];
              i++;
              while (i < lines.length && !lines[i].startsWith('```')) {
                buf.push(lines[i]);
                i++;
              }
              i++;
              const idx = codes.length;
              codes.push(buf.join('\\n'));
              html.push(`<div class="code-wrap"><button class="copy-btn" onclick="copyCode(${idx})">复制</button><pre><code>${esc(buf.join('\\n'))}</code></pre></div>`);
              continue;
            }
            if (/^\\s*---+$/.test(line)) { html.push('<hr>'); i++; continue; }
            const h = line.match(/^(#{1,4})\\s+(.*)$/);
            if (h) { html.push(`<h${h[1].length}>${inlineMd(h[2])}</h${h[1].length}>`); i++; continue; }
            if (line.startsWith('> ')) {
              let bq = [];
              while (i < lines.length && lines[i].startsWith('> ')) { bq.push(inlineMd(lines[i].slice(2))); i++; }
              html.push(`<blockquote>${bq.join('<br>')}</blockquote>`);
              continue;
            }
            if (line.includes('|') && i + 1 < lines.length && /^\\s*\\|?[\\s:-]+\\|[\\s|:-]+$/.test(lines[i + 1])) {
              const parseRow = r => r.trim().replace(/^\\||\\|$/g, '').split('|').map(c => c.trim());
              const headers = parseRow(line);
              i += 2;
              let rows = [];
              while (i < lines.length && lines[i].includes('|') && lines[i].trim() !== '') {
                rows.push(parseRow(lines[i]));
                i++;
              }
              let t = '<div class="table-wrap"><table><thead><tr>' + headers.map(c => `<th>${inlineMd(c)}</th>`).join('') + '</tr></thead><tbody>';
              t += rows.map(r => '<tr>' + r.map(c => `<td>${inlineMd(c)}</td>`).join('') + '</tr>').join('');
              t += '</tbody></table></div>';
              html.push(t);
              continue;
            }
            if (/^\\s*[-*+]\\s+/.test(line)) {
              let items = [];
              while (i < lines.length && /^\\s*[-*+]\\s+/.test(lines[i])) {
                items.push(`<li>${inlineMd(lines[i].replace(/^\\s*[-*+]\\s+/, ''))}</li>`);
                i++;
              }
              html.push(`<ul>${items.join('')}</ul>`);
              continue;
            }
            if (/^\\s*\\d+\\.\\s+/.test(line)) {
              let items = [];
              while (i < lines.length && /^\\s*\\d+\\.\\s+/.test(lines[i])) {
                items.push(`<li>${inlineMd(lines[i].replace(/^\\s*\\d+\\.\\s+/, ''))}</li>`);
                i++;
              }
              html.push(`<ol>${items.join('')}</ol>`);
              continue;
            }
            if (line.trim() === '') { i++; continue; }
            let para = [];
            while (i < lines.length && lines[i].trim() !== '' && !lines[i].startsWith('```') && !lines[i].startsWith('#') && !lines[i].startsWith('> ')) {
              para.push(inlineMd(lines[i]));
              i++;
            }
            html.push(`<p>${para.join('<br>')}</p>`);
          }
          window.__kumuCodes = codes;
          return html.join('\\n');
        }
        window.copyCode = function(idx) {
          if (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.kumuCopy) {
            window.webkit.messageHandlers.kumuCopy.postMessage(window.__kumuCodes[idx] || '');
          }
        };
        document.getElementById('root').innerHTML = renderMd(src);
        </script>
        </body>
        </html>
        """
    }
}

/// Loads a per-artifact HTML origin in a non-persistent WKWebView using a
/// per-artifact session Cookie injected via WKHTTPCookieStore (no token in URL).
struct SandboxedHtmlWebView: UIViewRepresentable {
    let url: URL
    let cookieName: String
    let cookieToken: String
    let cookiePath: String
    let secure: Bool
    let reloadToken: Int
    let onBlockedExternalURL: (URL) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(
            allowedHost: url.host ?? "",
            allowedPort: url.port,
            onBlockedExternalURL: onBlockedExternalURL
        )
    }

    func makeUIView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        let webView = WKWebView(frame: .zero, configuration: config)
        webView.navigationDelegate = context.coordinator
        webView.uiDelegate = context.coordinator
        return webView
    }

    func updateUIView(_ webView: WKWebView, context: Context) {
        let loadKey = "\(url.absoluteString)-\(cookieToken)-\(reloadToken)"
        guard context.coordinator.lastLoadKey != loadKey else { return }
        context.coordinator.lastLoadKey = loadKey
        context.coordinator.allowedHost = url.host ?? ""
        context.coordinator.allowedPort = url.port

        var cookieProps: [HTTPCookiePropertyKey: Any] = [
            .domain: url.host ?? "127.0.0.1",
            .path: cookiePath,
            .name: cookieName,
            .value: cookieToken,
            .maximumAge: "3600",
        ]
        if secure || url.scheme?.lowercased() == "https" {
            cookieProps[.secure] = "TRUE"
        }
        if let cookie = HTTPCookie(properties: cookieProps) {
            webView.configuration.websiteDataStore.httpCookieStore.setCookie(cookie) {
                webView.load(URLRequest(url: url))
            }
        } else {
            webView.load(URLRequest(url: url))
        }
    }

    final class Coordinator: NSObject, WKNavigationDelegate, WKUIDelegate {
        var allowedHost: String
        var allowedPort: Int?
        let onBlockedExternalURL: (URL) -> Void
        var lastLoadKey: String?

        init(allowedHost: String, allowedPort: Int?, onBlockedExternalURL: @escaping (URL) -> Void) {
            self.allowedHost = allowedHost
            self.allowedPort = allowedPort
            self.onBlockedExternalURL = onBlockedExternalURL
        }

        func webView(
            _ webView: WKWebView,
            decidePolicyFor navigationAction: WKNavigationAction,
            decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
        ) {
            guard let target = navigationAction.request.url else {
                decisionHandler(.cancel)
                return
            }
            let scheme = target.scheme?.lowercased() ?? ""
            if scheme == "about" {
                decisionHandler(.allow)
                return
            }
            if (scheme == "http" || scheme == "https"),
               target.host == allowedHost,
               target.port == allowedPort {
                decisionHandler(.allow)
                return
            }
            if navigationAction.navigationType == .linkActivated && (scheme == "http" || scheme == "https") {
                onBlockedExternalURL(target)
            }
            decisionHandler(.cancel)
        }

        func webView(
            _ webView: WKWebView,
            createWebViewWith configuration: WKWebViewConfiguration,
            for navigationAction: WKNavigationAction,
            windowFeatures: WKWindowFeatures
        ) -> WKWebView? {
            if let url = navigationAction.request.url,
               let scheme = url.scheme?.lowercased(),
               scheme == "http" || scheme == "https" {
                onBlockedExternalURL(url)
            }
            return nil
        }
    }
}
