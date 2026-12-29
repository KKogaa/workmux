pub struct Asset {
    pub content_type: &'static str,
    pub body: &'static [u8],
}

macro_rules! asset {
    ($content_type:literal, $file:literal) => {
        Asset {
            content_type: $content_type,
            body: include_bytes!(concat!("assets/", $file)),
        }
    };
}

pub fn find(path: &str) -> Option<Asset> {
    Some(match path {
        "/" => asset!("text/html; charset=utf-8", "index.html"),
        "/app.css" => asset!("text/css; charset=utf-8", "app.css"),
        "/graph.css" => asset!("text/css; charset=utf-8", "graph.css"),
        "/app.js" => asset!("text/javascript; charset=utf-8", "app.js"),
        "/format.js" => asset!("text/javascript; charset=utf-8", "format.js"),
        "/agents-view.js" => asset!("text/javascript; charset=utf-8", "agents-view.js"),
        "/graph-model.js" => asset!("text/javascript; charset=utf-8", "graph-model.js"),
        "/graph-layout.js" => asset!("text/javascript; charset=utf-8", "graph-layout.js"),
        "/graph-camera.js" => asset!("text/javascript; charset=utf-8", "graph-camera.js"),
        "/graph-draw.js" => asset!("text/javascript; charset=utf-8", "graph-draw.js"),
        "/graph-detail.js" => asset!("text/javascript; charset=utf-8", "graph-detail.js"),
        "/graph-view.js" => asset!("text/javascript; charset=utf-8", "graph-view.js"),
        "/bots-view.js" => asset!("text/javascript; charset=utf-8", "bots-view.js"),
        "/bot-page.js" => asset!("text/javascript; charset=utf-8", "bot-page.js"),
        "/quota-view.js" => asset!("text/javascript; charset=utf-8", "quota-view.js"),
        "/agent-actions.js" => asset!("text/javascript; charset=utf-8", "agent-actions.js"),
        "/agent-detail.js" => asset!("text/javascript; charset=utf-8", "agent-detail.js"),
        "/chat-view.js" => asset!("text/javascript; charset=utf-8", "chat-view.js"),
        "/markdown.js" => asset!("text/javascript; charset=utf-8", "markdown.js"),
        "/sw.js" => asset!("text/javascript; charset=utf-8", "sw.js"),
        "/manifest.webmanifest" => asset!("application/manifest+json", "manifest.webmanifest"),
        "/icon.svg" => asset!("image/svg+xml", "icon.svg"),
        "/icon-192.png" => asset!("image/png", "icon-192.png"),
        "/icon-512.png" => asset!("image/png", "icon-512.png"),
        _ => return None,
    })
}
