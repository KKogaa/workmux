use anyhow::Result;
use qrcode::QrCode;
use qrcode::render::unicode::Dense1x2;

pub fn render(data: &str) -> Result<String> {
    Ok(QrCode::new(data)?
        .render::<Dense1x2>()
        .dark_color(Dense1x2::Light)
        .light_color(Dense1x2::Dark)
        .build())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_a_pairing_url_compactly() {
        let code = render(
            "https://host.tail0.ts.net:8443/auth?token=abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG",
        )
        .unwrap();

        assert!(code.lines().count() < 30);
        assert!(code.chars().any(|c| "▀▄█".contains(c)));
    }
}
