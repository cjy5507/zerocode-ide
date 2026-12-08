//! The one door to the keychain items that hold a bot's endpoint API key.
//!
//! A bot's key never goes into `bots.json`, the bot's home, an argument list or
//! a log. It is kept under a service of its own, apart from every sign-in the
//! person has, and it is read in exactly one place:
//! [`read_bot_endpoint_api_key`], by the turn that is about to launch that
//! bot's isolated `zo`. Writing and deleting belong to the person's own
//! commands and to removing the bot.
//!
//! Tests never reach the machine's keychain: a test build has no way to build
//! the native store, and the process-wide door is backed by memory there.

use std::sync::OnceLock;

use zerocode_core::bots::model::validate_bot_id;
use zeroize::Zeroizing;

use crate::credential_store::{SecretStanding, VerifiedSecretError, VerifiedSecretStore};

/// Every bot endpoint key lives under this service, one item per bot ID.
const BOT_ENDPOINT_KEYCHAIN_SERVICE: &str = "dev.zerocode.app.bot-endpoint-key";

/// Where the bots' keys are kept.
struct BotEndpointKeychain {
    keys: VerifiedSecretStore,
}

impl BotEndpointKeychain {
    #[cfg(not(test))]
    fn native() -> Self {
        Self {
            keys: VerifiedSecretStore::new(BOT_ENDPOINT_KEYCHAIN_SERVICE),
        }
    }

    #[cfg(test)]
    fn with_secret_store(store: std::sync::Arc<dyn crate::credential_store::SecretStore>) -> Self {
        Self {
            keys: VerifiedSecretStore::with_store(store),
        }
    }

    /// `None` when no key is saved for the bot.
    fn read(&self, bot_id: &str) -> Result<Option<String>, String> {
        let account = account_of(bot_id)?;
        match self.keys.read(account) {
            Ok(key) => Ok(Some(key.to_string())),
            Err(VerifiedSecretError::Missing) => Ok(None),
            Err(error) => Err(unreadable(error)),
        }
    }

    /// Whether a key is saved, never the key.
    fn has(&self, bot_id: &str) -> Result<bool, String> {
        match self.keys.standing(account_of(bot_id)?) {
            SecretStanding::Available => Ok(true),
            SecretStanding::Missing => Ok(false),
            SecretStanding::Unreadable => Err(unreadable(VerifiedSecretError::Unavailable)),
        }
    }

    fn save(&self, bot_id: &str, api_key: Zeroizing<String>) -> Result<(), String> {
        self.keys
            .write(account_of(bot_id)?, api_key)
            .map_err(|error| match error {
                VerifiedSecretError::Empty => "the endpoint key is empty".to_string(),
                _ => "the endpoint key could not be saved in the keychain".to_string(),
            })
    }

    fn delete(&self, bot_id: &str) -> Result<(), String> {
        self.keys
            .delete(account_of(bot_id)?)
            .map_err(|_| "the endpoint key could not be removed from the keychain".to_string())
    }
}

/// The keychain account of a bot's key is its ID and nothing else a caller
/// could make up.
fn account_of(bot_id: &str) -> Result<&str, String> {
    validate_bot_id(bot_id)
        .map(|()| bot_id)
        .map_err(|_| "not a bot ID".to_string())
}

/// The words for a key that cannot be read. They never carry the key.
fn unreadable(error: VerifiedSecretError) -> String {
    match error {
        VerifiedSecretError::Unavailable => "the keychain is not available".to_string(),
        _ => "the saved endpoint key cannot be read".to_string(),
    }
}

fn keychain() -> &'static BotEndpointKeychain {
    static KEYCHAIN: OnceLock<BotEndpointKeychain> = OnceLock::new();
    KEYCHAIN.get_or_init(|| {
        #[cfg(not(test))]
        let keychain = BotEndpointKeychain::native();
        #[cfg(test)]
        let keychain = BotEndpointKeychain::with_secret_store(std::sync::Arc::new(
            crate::credential_store::MemorySecretStore::default(),
        ));
        keychain
    })
}

/// The key saved for `bot_id`, if any. Called by the turn that is about to
/// launch the bot's isolated `zo`, and by nothing else.
pub(crate) fn read_bot_endpoint_api_key(bot_id: &str) -> Result<Option<String>, String> {
    keychain().read(bot_id)
}

/// Whether a key is saved for `bot_id`. The window shows that and no more.
pub(crate) fn has_bot_endpoint_api_key(bot_id: &str) -> Result<bool, String> {
    keychain().has(bot_id)
}

/// Keeps `api_key` for `bot_id`. Only the person's own command calls this.
pub(crate) fn save_bot_endpoint_api_key(
    bot_id: &str,
    api_key: Zeroizing<String>,
) -> Result<(), String> {
    keychain().save(bot_id, api_key)
}

/// Removes the key saved for `bot_id`; no key is already removed. Only the
/// person's own command and removing the bot call this.
pub(crate) fn delete_bot_endpoint_api_key(bot_id: &str) -> Result<(), String> {
    keychain().delete(bot_id)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::credential_store::{MemorySecretStore, SecretOperation, SecretStoreErrorKind};

    const KEY: &str = "sk-fixture-bot-endpoint-key";

    fn fake() -> (Arc<MemorySecretStore>, BotEndpointKeychain) {
        let store = Arc::new(MemorySecretStore::default());
        (store.clone(), BotEndpointKeychain::with_secret_store(store))
    }

    fn key() -> Zeroizing<String> {
        Zeroizing::new(KEY.to_string())
    }

    #[test]
    fn the_bots_keys_have_a_service_of_their_own() {
        assert_eq!(
            BOT_ENDPOINT_KEYCHAIN_SERVICE,
            "dev.zerocode.app.bot-endpoint-key"
        );
    }

    #[test]
    fn a_key_is_saved_read_and_removed_through_the_injected_store() {
        let (_, keychain) = fake();
        assert_eq!(keychain.read("bot-local").unwrap(), None);
        assert!(!keychain.has("bot-local").unwrap());

        keychain.save("bot-local", key()).unwrap();
        assert_eq!(keychain.read("bot-local").unwrap().as_deref(), Some(KEY));
        assert!(keychain.has("bot-local").unwrap());
        assert!(!keychain.has("bot-other").unwrap(), "one item per bot");

        keychain.delete("bot-local").unwrap();
        assert_eq!(keychain.read("bot-local").unwrap(), None);
        assert!(!keychain.has("bot-local").unwrap());
        keychain.delete("bot-local").unwrap();
    }

    #[test]
    fn replacing_a_key_keeps_the_one_item() {
        let (_, keychain) = fake();
        keychain.save("bot-local", key()).unwrap();
        keychain
            .save("bot-local", Zeroizing::new("sk-second".to_string()))
            .unwrap();
        assert_eq!(
            keychain.read("bot-local").unwrap().as_deref(),
            Some("sk-second")
        );
    }

    #[test]
    fn only_a_bot_id_names_an_item_and_an_empty_key_is_refused() {
        let (store, keychain) = fake();
        for not_an_id in ["", "Bot A", "../escape", "bot/local", "BOT", "a b"] {
            assert!(keychain.read(not_an_id).is_err(), "{not_an_id:?}");
            assert!(keychain.has(not_an_id).is_err(), "{not_an_id:?}");
            assert!(keychain.save(not_an_id, key()).is_err(), "{not_an_id:?}");
            assert!(keychain.delete(not_an_id).is_err(), "{not_an_id:?}");
        }
        assert_eq!(
            keychain.save("bot-local", Zeroizing::new(String::new())),
            Err("the endpoint key is empty".to_string())
        );
        assert_eq!(store.secret("bot-local"), None, "nothing was stored");
    }

    #[test]
    fn a_refused_write_leaves_the_earlier_key_and_says_nothing_of_either() {
        let (store, keychain) = fake();
        keychain.save("bot-local", key()).unwrap();
        store.fail(SecretOperation::Write, SecretStoreErrorKind::AccessDenied);
        let refused = keychain
            .save("bot-local", Zeroizing::new("sk-never-stored".to_string()))
            .unwrap_err();
        assert!(!refused.contains(KEY) && !refused.contains("sk-never-stored"));
        store.allow(SecretOperation::Write);
        assert_eq!(keychain.read("bot-local").unwrap().as_deref(), Some(KEY));
    }

    #[test]
    fn an_unreadable_keychain_is_an_error_not_an_absent_key() {
        let (store, keychain) = fake();
        keychain.save("bot-local", key()).unwrap();
        store.fail(SecretOperation::Read, SecretStoreErrorKind::Unavailable);
        let error = keychain.read("bot-local").unwrap_err();
        assert_eq!(error, "the keychain is not available");
        assert!(!error.contains(KEY));
    }

    #[test]
    fn the_process_wide_door_is_backed_by_memory_in_a_test_build() {
        // A test build cannot construct the native store at all (it is gated
        // `cfg(not(test))`), so these calls never leave the process.
        let bot = "bot-process-wide-door";
        assert_eq!(read_bot_endpoint_api_key(bot).unwrap(), None);
        save_bot_endpoint_api_key(bot, key()).unwrap();
        assert!(has_bot_endpoint_api_key(bot).unwrap());
        assert_eq!(
            read_bot_endpoint_api_key(bot).unwrap().as_deref(),
            Some(KEY)
        );
        delete_bot_endpoint_api_key(bot).unwrap();
        assert!(!has_bot_endpoint_api_key(bot).unwrap());
    }
}
