//! 设备身份：一张自签名证书和它的私钥。指纹是证书 DER 编码的 SHA-256。

use std::fmt::Write as _;
use std::path::Path;

use crate::NetError;

/// 证书指纹（SHA-256）。
pub type Fingerprint = [u8; 32];

/// 计算证书的指纹。
#[must_use]
pub fn fingerprint_of(cert_der: &[u8]) -> Fingerprint {
    let digest = ring::digest::digest(&ring::digest::SHA256, cert_der);
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_ref());
    out
}

/// 指纹的十六进制表示（64 个小写字符）。
#[must_use]
pub fn to_hex(fingerprint: &Fingerprint) -> String {
    let mut out = String::with_capacity(64);
    for byte in fingerprint {
        // 向 String 写入不会失败。
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// 解析十六进制指纹，不区分大小写，必须恰好 64 个字符。
pub fn parse_hex(text: &str) -> Result<Fingerprint, NetError> {
    let bad = || NetError::Tls(format!("指纹必须是 64 个十六进制字符：{text}"));
    let text = text.trim();
    if text.len() != 64 || !text.is_ascii() {
        return Err(bad());
    }
    let mut out = [0u8; 32];
    for (slot, pair) in out.iter_mut().zip(text.as_bytes().chunks(2)) {
        let pair = std::str::from_utf8(pair).map_err(|_| bad())?;
        *slot = u8::from_str_radix(pair, 16).map_err(|_| bad())?;
    }
    Ok(out)
}

/// 设备身份。
#[derive(Clone)]
pub struct Identity {
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 不输出私钥。
        f.debug_struct("Identity")
            .field("fingerprint", &to_hex(&self.fingerprint()))
            .finish()
    }
}

const CERT_FILE: &str = "identity.crt";
const KEY_FILE: &str = "identity.key";

fn io(what: &str, path: &Path, e: &std::io::Error) -> NetError {
    NetError::Io(format!("{what} {}：{e}", path.display()))
}

// Rust 1.97 的 File::lock 在 Android 上直接返回 Unsupported。系统支持 flock，
// 独立打开同一路径的线程和进程互斥，最后一个持锁的文件描述符关闭时自动释放。
#[cfg(any(target_os = "android", all(test, target_os = "linux")))]
fn android_lock(file: &std::fs::File) -> std::io::Result<()> {
    use rustix::fs::{flock, FlockOperation};
    rustix::io::retry_on_intr(|| flock(file, FlockOperation::LockExclusive)).map_err(Into::into)
}

impl Identity {
    /// 生成新的身份（ECDSA P-256 自签名证书）。
    pub fn generate() -> Result<Self, NetError> {
        let certified = rcgen::generate_simple_self_signed(vec!["peerdesk".to_owned()])
            .map_err(|e| NetError::Tls(format!("生成证书失败：{e}")))?;
        Ok(Self {
            cert_der: certified.cert.der().to_vec(),
            key_der: certified.key_pair.serialize_der(),
        })
    }

    /// 从目录加载身份。证书和私钥同时不存在时才生成，不覆盖孤立的原件。
    pub fn load_or_create(dir: &Path) -> Result<Self, NetError> {
        use std::fs::OpenOptions;
        use std::io::Write;
        #[cfg(unix)]
        use std::os::unix::fs::OpenOptionsExt;

        let (cert_path, key_path) = (dir.join(CERT_FILE), dir.join(KEY_FILE));
        if cert_path.is_file() && key_path.is_file() {
            return Self::read_existing(dir);
        }
        std::fs::create_dir_all(dir).map_err(|e| io("创建目录", dir, &e))?;
        // 首次启动的窗口、会话和凭据保存可能同时需要身份。锁仅用于首次生成，
        // 锁内再次检查，最后原子发布证书，确保接收方不会看到只写了一部分的密钥。
        let lock_path = dir.join("identity.lock");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(|e| io("打开", &lock_path, &e))?;
        #[cfg(target_os = "android")]
        let locked = android_lock(&lock);
        #[cfg(not(target_os = "android"))]
        let locked = lock.lock();
        locked.map_err(|e| io("锁定", &lock_path, &e))?;
        if cert_path
            .try_exists()
            .map_err(|e| io("读取", &cert_path, &e))?
            || key_path
                .try_exists()
                .map_err(|e| io("读取", &key_path, &e))?
        {
            return Self::read_existing(dir);
        }
        let identity = Self::generate()?;
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut private = options
            .open(&key_path)
            .map_err(|e| io("创建", &key_path, &e))?;
        let tmp = dir.join("identity.crt.tmp");
        let result = (|| {
            private
                .write_all(&identity.key_der)
                .and_then(|()| private.sync_all())
                .map_err(|e| io("写入", &key_path, &e))?;
            let mut cert = options.open(&tmp).map_err(|e| io("创建", &tmp, &e))?;
            let write = cert
                .write_all(&identity.cert_der)
                .and_then(|()| cert.sync_all());
            drop(cert);
            write
                .and_then(|()| std::fs::rename(&tmp, &cert_path))
                .map_err(|e| {
                    let _ = std::fs::remove_file(&tmp);
                    io("写入", &cert_path, &e)
                })
        })();
        drop(private);
        if let Err(error) = result {
            let _ = std::fs::remove_file(&key_path);
            return Err(error);
        }
        Ok(identity)
    }

    fn read_existing(dir: &Path) -> Result<Self, NetError> {
        let (cert, key) = (dir.join(CERT_FILE), dir.join(KEY_FILE));
        Ok(Self {
            cert_der: std::fs::read(&cert).map_err(|e| io("读取", &cert, &e))?,
            key_der: std::fs::read(&key).map_err(|e| io("读取", &key, &e))?,
        })
    }

    /// 仅从已有身份派生本地加密密钥。身份缺失、损坏或私钥权限过宽时拒绝使用。
    #[cfg(target_os = "linux")]
    pub fn local_key(dir: &Path, purpose: &[u8]) -> Result<[u8; 32], NetError> {
        use ring::hkdf;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
        use std::os::unix::fs::PermissionsExt;

        let key = dir.join(KEY_FILE);
        let meta = key.symlink_metadata().map_err(|e| io("读取", &key, &e))?;
        if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 {
            return Err(NetError::Io(
                "客户端私钥必须为仅本用户可读写的普通文件".into(),
            ));
        }
        let id = Self::read_existing(dir)?;
        rustls::sign::CertifiedKey::from_der(
            vec![CertificateDer::from(id.cert_der)],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(id.key_der.clone())),
            &rustls::crypto::ring::default_provider(),
        )
        .map_err(|_| NetError::Tls("客户端身份校验失败".into()))?;
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, b"PeerDesk local credentials v2");
        let prk = salt.extract(&id.key_der);
        let mut key = [0u8; 32];
        prk.expand(&[purpose], hkdf::HKDF_SHA256)
            .and_then(|okm| okm.fill(&mut key))
            .map_err(|_| NetError::Tls("派生本地密钥失败".into()))?;
        Ok(key)
    }

    /// 用已有设备身份派生仅对指定账号服务有效的访问记录索引。不能从公开指纹推算。
    /// 只在认证后的 HTTPS 请求体使用，不能写入日志、URL 或通讯录。
    #[must_use]
    pub fn host_access_slot(&self, service: &str) -> String {
        use ring::hmac;
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.key_der);
        let mut mac = hmac::Context::with_key(&key);
        mac.update(b"PeerDesk/host-access/v1\0");
        mac.update(service.as_bytes());
        let mut output = String::with_capacity(64);
        for byte in mac.sign().as_ref() {
            let _ = write!(output, "{byte:02x}");
        }
        output
    }

    /// 证书的 DER 编码。
    #[must_use]
    pub fn cert_der(&self) -> &[u8] {
        &self.cert_der
    }

    /// 私钥的 PKCS#8 DER 编码。
    #[must_use]
    pub fn key_der(&self) -> &[u8] {
        &self.key_der
    }

    /// 指纹。
    #[must_use]
    pub fn fingerprint(&self) -> Fingerprint {
        fingerprint_of(&self.cert_der)
    }

    /// 由指纹前 8 个字节得到的设备标识，用于握手消息和日志。
    #[must_use]
    pub fn device_id(&self) -> u64 {
        let fp = self.fingerprint();
        u64::from_be_bytes([fp[0], fp[1], fp[2], fp[3], fp[4], fp[5], fp[6], fp[7]])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip_and_errors() {
        let fp: Fingerprint = std::array::from_fn(|i| u8::try_from(i * 7 % 256).unwrap());
        let hex = to_hex(&fp);
        assert_eq!(hex.len(), 64);
        assert_eq!(parse_hex(&hex).unwrap(), fp);
        assert_eq!(
            parse_hex(&format!("  {}\n", hex.to_uppercase())).unwrap(),
            fp
        );
        for bad in [
            "",
            "abcd",
            &"g".repeat(64),
            &"é".repeat(32),
            &"a".repeat(65),
        ] {
            assert!(matches!(parse_hex(bad), Err(NetError::Tls(_))), "{bad}");
        }
    }

    #[test]
    fn generated_identities_are_distinct() {
        let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        assert_ne!(a.fingerprint(), b.fingerprint());
        assert_ne!(a.device_id(), b.device_id());
        assert_eq!(a.fingerprint(), fingerprint_of(a.cert_der()));
        assert!(!a.key_der().is_empty());
        let debug = format!("{a:?}");
        assert!(debug.contains(&to_hex(&a.fingerprint())));
    }

    #[test]
    fn concurrent_initializers_share_an_identity_and_keep_a_surviving_private_key() {
        let dir = std::env::temp_dir().join(format!("peerdesk-id-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let barrier = std::sync::Barrier::new(6);
        std::thread::scope(|scope| {
            let work: Vec<_> = (0..6)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        Identity::load_or_create(&dir).unwrap().fingerprint()
                    })
                })
                .collect();
            let ids: Vec<_> = work
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .collect();
            assert!(ids.windows(2).all(|pair| pair.first() == pair.last()));
        });
        let before = std::fs::read(dir.join(KEY_FILE)).unwrap();
        std::fs::remove_file(dir.join(CERT_FILE)).unwrap();
        assert!(Identity::load_or_create(&dir).is_err());
        assert_eq!(before, std::fs::read(dir.join(KEY_FILE)).unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(any(target_os = "android", target_os = "linux"))]
    #[test]
    fn android_identity_lock_excludes_other_opens_until_drop() {
        use rustix::fs::{flock, FlockOperation};
        let path = std::env::temp_dir().join(format!("peerdesk-id-lock-{}", std::process::id()));
        let owner = std::fs::File::create_new(&path).unwrap();
        let other = std::fs::File::open(&path).unwrap();
        android_lock(&owner).unwrap();
        assert_eq!(
            flock(&other, FlockOperation::NonBlockingLockShared),
            Err(rustix::io::Errno::WOULDBLOCK)
        );
        drop(owner);
        flock(&other, FlockOperation::NonBlockingLockExclusive).unwrap();
        drop(other);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn load_or_create_persists() {
        let dir = std::env::temp_dir().join(format!("peerdesk-id-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = Identity::load_or_create(&dir).unwrap();
        let second = Identity::load_or_create(&dir).unwrap();
        assert_eq!(first.fingerprint(), second.fingerprint());
        assert_eq!(first.key_der(), second.key_der());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(KEY_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
        // 目录位置不可用：路径上有一个普通文件
        let file = std::env::temp_dir().join(format!("peerdesk-idfile-{}", std::process::id()));
        std::fs::write(&file, b"x").unwrap();
        assert!(matches!(
            Identity::load_or_create(&file.join("sub")),
            Err(NetError::Io(_))
        ));
        std::fs::remove_file(&file).unwrap();
    }
}
