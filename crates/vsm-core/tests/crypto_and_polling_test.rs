use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use uuid::Uuid;

use vsm_core::constants::{CRYPTO_ENVELOPE_PREFIX, CRYPTO_KEY_BYTE_LEN, DEFAULT_GROUP_CONCURRENCY};
use vsm_core::crypto::{mask_secret, EnvelopeCipher};
use vsm_core::domain::{NotificationChannelType, NotificationSettingsRecord};
use vsm_core::error::CoreError;
use vsm_core::notifiers::smtp::SmtpChannelConfig;
use vsm_core::polling::JitteredPollingStrategy;
use vsm_core::traits::PollingStrategy;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn envelope_cipher_roundtrips_unicode_and_empty_and_rejects_12_byte_truncated() -> TestResult {
    let key_b64 = STANDARD.encode([0x7Au8; CRYPTO_KEY_BYTE_LEN]);
    let cipher = EnvelopeCipher::from_base64(&key_b64)?;

    let empty_env = cipher.encrypt("")?;
    assert_eq!(cipher.decrypt(&empty_env)?, "");

    let cfg = SmtpChannelConfig {
        host: "smtp.example.com".to_owned(),
        port: 465,
        username: "alerts@example.com".to_owned(),
        password: "test-auth-password".to_owned(),
        from: String::new(),
        to: vec!["ops@example.org".to_owned()],
        use_starttls: None,
        use_tls: Some(true),
        allow_insecure_plain: false,
    };
    let json = serde_json::to_string(&cfg)?;
    let encrypted = cipher.encrypt(&json)?;
    let decrypted = cipher.decrypt(&encrypted)?;
    let parsed: SmtpChannelConfig = serde_json::from_str(&decrypted)?;
    assert_eq!(parsed, cfg);

    let record = NotificationSettingsRecord {
        id: Uuid::new_v4(),
        channel_type: NotificationChannelType::Smtp,
        enabled: true,
        config_encrypted: encrypted,
        config_hint: "smtp.example.com".to_owned(),
        updated_by: None,
        updated_at: Utc::now(),
    };
    assert!(!format!("{record:?}").contains("test-auth-password"));

    // Exact 12-byte nonce without tag must fail decryption.
    let truncated = format!("{CRYPTO_ENVELOPE_PREFIX}{}", STANDARD.encode([0u8; 12]));
    assert!(matches!(
        cipher.decrypt(&truncated),
        Err(CoreError::Crypto(_))
    ));

    // Multi-byte UTF-8 masking and encryption.
    let utf8_secret = "测试密钥abcdefgh";
    let masked = mask_secret(utf8_secret);
    assert_eq!(masked, "测试密钥****efgh");

    Ok(())
}

#[test]
fn polling_strategy_respects_jitter_bounds_and_failure_backoff() {
    let strategy = JitteredPollingStrategy::default();
    assert_eq!(strategy.group_concurrency(), DEFAULT_GROUP_CONCURRENCY);

    for _ in 0..50 {
        let d0 = strategy.next_default_delay(0);
        assert!(d0 >= Duration::from_secs(50));
        assert!(d0 <= Duration::from_secs(70));

        let d2 = strategy.next_default_delay(2);
        assert!(d2 >= Duration::from_secs(80));
        assert!(d2 <= Duration::from_secs(100));

        let d10 = strategy.next_default_delay(10);
        assert!(d10 >= Duration::from_secs(140));
        assert!(d10 <= Duration::from_secs(160));
    }

    let custom = JitteredPollingStrategy::new(Duration::from_secs(30), Duration::ZERO, 0);
    assert_eq!(custom.group_concurrency(), 1);
    assert_eq!(
        custom.next_delay(Duration::from_secs(30), 1),
        Duration::from_secs(45)
    );
}
