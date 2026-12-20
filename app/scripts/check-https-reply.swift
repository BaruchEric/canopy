// Run with swift app/scripts/check-https-reply.swift on a Mac.
// Exercise WebKit's reply path without contacting a backend or using the Keychain.
import AppKit
import WebKit

@MainActor
final class Probe: NSObject, WKScriptMessageHandlerWithReply, WKNavigationDelegate {
    let configuration = WKWebViewConfiguration()
    lazy var web = WKWebView(frame: .zero, configuration: configuration)
    var allowed = 0
    var denied = 0

    func start() {
        configuration.websiteDataStore = .nonPersistent()
        configuration.userContentController.addScriptMessageHandler(
            self, contentWorld: .page, name: "canopyHello")
        web.navigationDelegate = self
        web.loadHTMLString("""
            <meta http-equiv="Content-Security-Policy" content="connect-src 'none'">
            <iframe srcdoc="<p>child</p>"></iframe>
            """, baseURL: URL(string: "https://fixture.invalid:8443/")!)
    }

    func userContentController(_ controller: WKUserContentController,
                               didReceive message: WKScriptMessage,
                               replyHandler: @escaping (Any?, String?) -> Void) {
        let origin = message.frameInfo.securityOrigin
        guard message.frameInfo.isMainFrame, origin.protocol == "https",
              origin.host == "fixture.invalid", origin.port == 8443,
              message.body as? String == "hello" else {
            denied += 1
            replyHandler(nil, "refused")
            return
        }
        allowed += 1
        DispatchQueue.main.async { replyHandler(["version": 1], nil) }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        webView.callAsyncJavaScript("""
            const ask = (frame, body) => frame.webkit.messageHandlers.canopyHello.postMessage(body);
            const results = await Promise.allSettled([
              ask(window, 'hello'), ask(frames[0], 'hello'), ask(window, 'token_set')
            ]);
            return results[0].value?.version === 1 &&
              results.slice(1).every(r => r.status === 'rejected');
            """, arguments: [:], in: nil, in: .page) { result in
            guard case .success(let answer) = result, answer as? Bool == true,
                  self.allowed == 1, self.denied == 2 else {
                print("FAIL WebKit reply, allowed \(self.allowed), denied \(self.denied)")
                exit(1)
            }
            print("PASS HTTPS fixture, async hello reply, child and wrong command refused")
            exit(0)
        }
    }
}

MainActor.assumeIsolated {
    let application = NSApplication.shared
    let probe = Probe()
    probe.start()
    DispatchQueue.main.asyncAfter(deadline: .now() + 20) {
        print("FAIL WebKit reply timed out")
        exit(1)
    }
    application.run()
}
