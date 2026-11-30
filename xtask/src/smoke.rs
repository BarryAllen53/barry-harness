use std::{io, path::Path};

use bh_auth::CredentialStore;
use bh_compat::{KeyState, presets};
use bh_config::Settings;
use bh_types::ProviderSpec;

use crate::Outcome;

pub fn run(_root: &Path) -> io::Result<Outcome> {
    let settings = bh_config::Config::open().settings().clone();
    let store = CredentialStore::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let providers = candidates(&settings);
    if providers.is_empty() {
        println!("smoke: no configurable provider is enabled");
        return Ok(Outcome::Failed);
    }
    let mut working = 0;
    for spec in providers {
        let stored = store.get_compat(&spec.credential_key).ok().flatten();
        let key = match bh_compat::key_for(&spec, stored.as_ref()) {
            KeyState::Usable(key) => Some(key),
            KeyState::NotNeeded => None,
            KeyState::Missing => {
                println!("{}: skipped, no key is stored", spec.id);
                continue;
            }
            KeyState::WrongOrigin => {
                println!(
                    "{}: skipped, the stored key belongs to another host",
                    spec.id
                );
                continue;
            }
        };
        match runtime.block_on(bh_compat::list_models(&spec, key.as_deref())) {
            Ok(models) if models.is_empty() => println!("{}: answered with no models", spec.id),
            Ok(models) => {
                working += 1;
                println!("{}: {} models", spec.id, models.len());
            }
            Err(error) => println!("{}: failed: {error}", spec.id),
        }
    }
    if working == 0 {
        eprintln!("smoke: no provider answered");
        Ok(Outcome::Failed)
    } else {
        println!("smoke: {working} provider(s) answered");
        Ok(Outcome::Passed)
    }
}

fn candidates(settings: &Settings) -> Vec<ProviderSpec> {
    let mut specs: Vec<ProviderSpec> = presets::ready()
        .into_iter()
        .filter(|spec| settings.enabled_providers.contains(&spec.id))
        .collect();
    for own in &settings.custom_providers {
        if !specs.iter().any(|spec| spec.id == own.id) {
            specs.push(own.clone());
        }
    }
    specs.sort_by(|left, right| left.id.cmp(&right.id));
    specs
}
