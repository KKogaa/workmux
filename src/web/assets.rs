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
        "/app.js" => asset!("text/javascript; charset=utf-8", "app.js"),
        "/markdown.js" => asset!("text/javascript; charset=utf-8", "markdown.js"),
        "/sw.js" => asset!("text/javascript; charset=utf-8", "sw.js"),
        "/manifest.webmanifest" => asset!("application/manifest+json", "manifest.webmanifest"),
        "/icon.svg" => asset!("image/svg+xml", "icon.svg"),
        "/icon-192.png" => asset!("image/png", "icon-192.png"),
        "/icon-512.png" => asset!("image/png", "icon-512.png"),
        _ => return None,
    })
}
