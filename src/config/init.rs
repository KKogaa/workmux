use crate::config::Config;
use crate::config::EXAMPLE_PROJECT_CONFIG;
use crate::config::global_config_path;
use std::fs;

impl Config {
    pub fn init() -> anyhow::Result<()> {
        use std::path::PathBuf;

        let config_path = PathBuf::from(".workmux.yaml");

        if config_path.exists() {
            return Err(anyhow::anyhow!(
                ".workmux.yaml already exists. Remove it first if you want to regenerate it."
            ));
        }

        fs::write(&config_path, EXAMPLE_PROJECT_CONFIG)?;

        println!("✓ Created .workmux.yaml");
        println!("\nThis file provides project-specific overrides.");
        println!(
            "For global settings, edit {}",
            global_config_path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "~/.config/workmux/config.yaml".to_string())
        );

        Ok(())
    }
}
