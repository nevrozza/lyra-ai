//! Private, role-separated credential stores for the standalone client.
//! The application supplies an owner-controlled local data directory, never
//! a workspace or path from a network request. Hold the store for the entire
//! process lifetime; its lock excludes another cooperating instance.
use std::{fs::{self, File, OpenOptions}, io::{self, Read, Write}, net::SocketAddr, path::{Path, PathBuf}, sync::Mutex};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{client_pairing::Token, client_tls::{Host, Identity, Peer}};

const VERSION: u16 = 1;
const MAX_RECORD: usize = 32 * 1024;
const MAX_DISK: usize = 64 * 1024;
// Only the WebUI session record carries a bounded model catalog (1000 IDs).
const MAX_WEBUI_RECORD: usize = 3 * 1024 * 1024;
const MAX_WEBUI_DISK: usize = 6 * 1024 * 1024;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid or unsafe Lyra device credential store")
}

fn safe_metadata(meta: &fs::Metadata, directory: bool) -> io::Result<()> {
    if meta.file_type().is_symlink() || (if directory { !meta.is_dir() } else { !meta.is_file() }) {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no arguments or memory access.
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0
            || (!directory && meta.nlink() != 1) {
            return Err(invalid());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reject all reparse points, not just ordinary symbolic links.
        if meta.file_attributes() & 0x400 != 0 { return Err(invalid()); }
    }
    Ok(())
}

fn private_open(path: &Path, write: bool, create: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(write).create(create);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    safe_metadata(&file.metadata()?, false)?;
    Ok(file)
}

struct Store {
    dir: PathBuf,
    _lock: File,
    max_record: usize,
    max_disk: usize,
}

impl Store {
    fn open(base: &Path, name: &str) -> io::Result<Self> {
        if !base.is_absolute() { return Err(invalid()); }
        let dir = base.join(name);
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        match builder.create(&dir) {
            Ok(()) => {},
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {},
            Err(error) => return Err(error),
        }
        safe_metadata(&fs::symlink_metadata(&dir)?, true)?;
        let lock = private_open(&dir.join("owner.lock"), true, true)?;
        lock.try_lock().map_err(|error| io::Error::other(format!("Lyra credential store already in use: {error}")))?;
        let (max_record,max_disk)=if name=="webui-session"{(MAX_WEBUI_RECORD,MAX_WEBUI_DISK)}else{(MAX_RECORD,MAX_DISK)};
        Ok(Self { dir, _lock: lock, max_record, max_disk })
    }

    fn path(&self) -> PathBuf { self.dir.join("credentials.bin") }

    fn read<T: DeserializeOwned>(&self) -> io::Result<Option<T>> {
        safe_metadata(&fs::symlink_metadata(&self.dir)?, true)?;
        let file = match private_open(&self.path(), false, false) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take((self.max_disk + 1) as u64).read_to_end(&mut bytes)?;
        if bytes.is_empty() || bytes.len() > self.max_disk { return Err(invalid()); }
        let plain = protection::decode(bytes)?;
        if plain.is_empty() || plain.len() > self.max_record { return Err(invalid()); }
        serde_json::from_slice(&plain).map(Some).map_err(|_| invalid())
    }

    fn write(&self, value: &impl Serialize) -> io::Result<()> {
        safe_metadata(&fs::symlink_metadata(&self.dir)?, true)?;
        let path = self.path();
        match fs::symlink_metadata(&path) {
            Ok(meta) => safe_metadata(&meta, false)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {},
            Err(error) => return Err(error),
        }
        let plain = serde_json::to_vec(value).map_err(|_| invalid())?;
        if plain.is_empty() || plain.len() > self.max_record { return Err(invalid()); }
        let encoded = protection::encode(plain)?;
        if encoded.is_empty() || encoded.len() > self.max_disk { return Err(invalid()); }
        let mut temp = tempfile::NamedTempFile::new_in(&self.dir)?;
        safe_metadata(&temp.as_file().metadata()?, false)?;
        temp.write_all(&encoded)?;
        temp.as_file().sync_all()?;
        temp.persist(&path).map_err(|error| error.error)?;
        // Persist the replacement directory entry on Unix, not just its contents.
        #[cfg(unix)]
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }
}

#[cfg(unix)]
mod protection {
    use std::io;
    // Unix relies on owner-only 0700 directory / 0600 files. No fake
    // encryption using a key saved beside the encrypted credentials.
    pub(super) fn encode(bytes: Vec<u8>) -> io::Result<Vec<u8>> { Ok(bytes) }
    pub(super) fn decode(bytes: Vec<u8>) -> io::Result<Vec<u8>> { Ok(bytes) }
}

#[cfg(windows)]
mod protection {
    use std::{io, ptr::{null, null_mut}};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN},
    };

    struct Blob(CRYPT_INTEGER_BLOB);
    impl Drop for Blob {
        fn drop(&mut self) {
            if !self.0.pbData.is_null() {
                // SAFETY: DPAPI allocated this output via LocalAlloc. Free it
                // exactly once after copying, including on an error path.
                unsafe { LocalFree(self.0.pbData.cast()); }
            }
        }
    }

    fn transform(mut bytes: Vec<u8>, encrypt: bool) -> io::Result<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(bytes.len()).map_err(|_| super::invalid())?,
            pbData: bytes.as_mut_ptr(),
        };
        let mut output = Blob(CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() });
        // SAFETY: input and output buffers remain live for the call. Optional
        // arguments are null. User-scope DPAPI, never LOCAL_MACHINE or UI.
        let ok = unsafe {
            if encrypt {
                CryptProtectData(&input, null(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output.0)
            } else {
                CryptUnprotectData(&input, null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output.0)
            }
        };
        if ok == 0 { return Err(io::Error::last_os_error()); }
        if output.0.pbData.is_null() || output.0.cbData == 0 || output.0.cbData as usize > super::MAX_WEBUI_DISK {
            return Err(super::invalid());
        }
        // SAFETY: successful DPAPI call owns a valid output buffer of cbData bytes.
        Ok(unsafe { std::slice::from_raw_parts(output.0.pbData, output.0.cbData as usize) }.to_vec())
    }

    pub(super) fn encode(bytes: Vec<u8>) -> io::Result<Vec<u8>> { transform(bytes, true) }
    pub(super) fn decode(bytes: Vec<u8>) -> io::Result<Vec<u8>> { transform(bytes, false) }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HostRecord {
    version: u16,
    certificate: String,
    key: String,
    // Preserve existing pairings when opening the old single-token record.
    #[serde(default, skip_serializing_if="Option::is_none")]
    token: Option<String>,
    #[serde(default)]
    tokens: Vec<String>,
}

/// Durable host identity and independent enrolled devices are replaced as
/// one atomic owner-private record. Revoking preserves the host certificate.
pub struct HostStore {
    store: Store,
    record: Mutex<HostRecord>,
}

impl HostStore {
    pub fn open(base: &Path) -> io::Result<(Self, Host)> {
        let store = Store::open(base, "client-host")?;
        let (mut record, identity) = match store.read::<HostRecord>()? {
            Some(record) => {
                if record.version != VERSION { return Err(invalid()); }
                let identity = Identity::from_der(
                    URL_SAFE_NO_PAD.decode(&record.certificate).map_err(|_| invalid())?,
                    URL_SAFE_NO_PAD.decode(&record.key).map_err(|_| invalid())?,
                )?;
                (record, identity)
            }
            None => {
                let identity = Identity::generate()?;
                let record = HostRecord {
                    version: VERSION,
                    certificate: URL_SAFE_NO_PAD.encode(identity.certificate_der()),
                    key: URL_SAFE_NO_PAD.encode(identity.private_key_der()),
                    token: None, tokens: Vec::new(),
                };
                store.write(&record)?;
                (record, identity)
            }
        };
        let migrated = if let Some(token) = record.token.take() {
            if !record.tokens.is_empty() { return Err(invalid()); }
            record.tokens.push(token);
            true
        } else { false };
        if record.tokens.len() > crate::client_tls::MAX_PAIRED_CLIENTS { return Err(invalid()); }
        let tokens = record.tokens.iter().map(|token|Token::parse(token)).collect::<io::Result<Vec<_>>>()?;
        let ids = tokens.iter().map(Token::device_id).collect::<std::collections::BTreeSet<_>>();
        if ids.len()!=tokens.len(){return Err(invalid());}
        if migrated { store.write(&record)?; }
        Ok((Self { store, record: Mutex::new(record) }, Host::new(identity, tokens)))
    }

    pub fn enroll(&self, token: &Token) -> io::Result<()> {
        let mut record = self.record.lock().expect("host credential store");
        if record.tokens.len() >= crate::client_tls::MAX_PAIRED_CLIENTS || record.tokens.iter().any(|v|token.matches(v)) {
            return Err(io::Error::other("Client capacity or duplicate credential"));
        }
        let mut next = record.clone();
        next.tokens.push(token.expose());
        self.store.write(&next)?;
        *record = next;
        Ok(())
    }

    pub fn clear_device(&self, id: &str) -> io::Result<()> {
        let mut record = self.record.lock().expect("host credential store");
        let mut next=record.clone();
        next.tokens.retain(|v|Token::parse(v).is_ok_and(|token|token.device_id()!=id));
        if next.tokens.len()+1 != record.tokens.len(){return Err(invalid());}
        self.store.write(&next)?;
        *record=next;
        Ok(())
    }

    pub fn clear(&self) -> io::Result<()> {
        let mut record = self.record.lock().expect("host credential store");
        let mut next = record.clone();
        next.tokens.clear();
        self.store.write(&next)?;
        *record = next;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientRecord {
    version: u16,
    device: Option<SavedPeer>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedPeer {
    endpoint: SocketAddr,
    certificate: String,
    token: String,
}

pub struct Credentials {
    pub peer: Peer,
    pub token: Token,
}

pub struct ClientStore {
    store: Store,
}

impl ClientStore {
    pub fn open(base: &Path) -> io::Result<Self> {
        Ok(Self { store: Store::open(base, "client-peer")? })
    }

    /// Separate pinned credentials per additional compute connection. Slot
    /// zero retains the legacy on-disk store for upgrades.
    pub fn open_slot(base: &Path, slot: u8) -> io::Result<Self> {
        match slot {
            0 => Self::open(base),
            1..=7 => Ok(Self { store: Store::open(base, &format!("client-peer-{slot}"))? }),
            _ => Err(io::Error::new(io::ErrorKind::InvalidInput,"Invalid compute connection slot")),
        }
    }

    pub fn load(&self) -> io::Result<Option<Credentials>> {
        let Some(record) = self.store.read::<ClientRecord>()? else { return Ok(None); };
        if record.version != VERSION { return Err(invalid()); }
        record.device.map(|device| {
            Ok(Credentials {
                peer: Peer::from_der(device.endpoint, URL_SAFE_NO_PAD.decode(device.certificate).map_err(|_| invalid())?)?,
                token: Token::parse(&device.token)?,
            })
        }).transpose()
    }

    /// The caller serializes local pairing/forget actions and stops any
    /// active supervisor before changing the saved peer.
    pub fn save(&mut self, peer: &Peer, token: &Token) -> io::Result<()> {
        if self.load()?.is_some() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "Forget the existing Lyra peer first"));
        }
        self.store.write(&ClientRecord { version: VERSION, device: Some(SavedPeer {
            endpoint: peer.endpoint(),
            certificate: URL_SAFE_NO_PAD.encode(peer.certificate_der()),
            token: token.expose(),
        }) })
    }

    /// Called by the serialized owner actor only after authenticating the
    /// replacement endpoint with the saved certificate and device token.
    /// No replacement identity or token can be supplied by this operation.
    pub fn relocate(&mut self, expected: SocketAddr, endpoint: SocketAddr) -> io::Result<()> {
        let mut record = self.store.read::<ClientRecord>()?.ok_or_else(invalid)?;
        if record.version != VERSION { return Err(invalid()); }
        let device = record.device.as_mut().ok_or_else(invalid)?;
        if device.endpoint != expected {
            return Err(io::Error::other("Saved compute address changed during relocation"));
        }
        let peer = Peer::from_der(device.endpoint, URL_SAFE_NO_PAD.decode(&device.certificate).map_err(|_| invalid())?)?;
        peer.relocated(endpoint)?;
        Token::parse(&device.token)?;
        device.endpoint = endpoint;
        self.store.write(&record)
    }

    pub fn clear(&mut self) -> io::Result<()> {
        self.store.write(&ClientRecord { version: VERSION, device: None })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalRecord {
    version: u16,
    token: String,
}

/// Owner-only external provider registry. Same OS-specific credential
/// protection and atomic writes as device credentials; never shared with peers.
/// Separate native Open WebUI session credentials; never accessible via MCP.
pub struct WebuiSessionStore { store: Store }
impl WebuiSessionStore {
    pub fn open(base:&Path)->io::Result<Self>{Ok(Self{store:Store::open(base,"webui-session")?})}
    pub fn read<T:DeserializeOwned>(&self)->io::Result<Option<T>>{self.store.read()}
    pub fn write(&self,value:&impl Serialize)->io::Result<()>{self.store.write(value)}
}

pub struct ExternalApiStore { store: Store }
impl ExternalApiStore {
    pub fn open(base:&Path)->io::Result<Self>{Ok(Self{store:Store::open(base,"external-api")?})}
    pub fn read<T:DeserializeOwned>(&self)->io::Result<Option<T>>{self.store.read()}
    pub fn write(&self,value:&impl Serialize)->io::Result<()>{self.store.write(value)}
}

/// Browser-only persistent credential; independent of MCP and the
/// ephemeral interactive CLI owner credential. The caller holds this store
/// for the lifetime of the Client.
pub struct BrowserAuth {
    store: Store,
    token: Token,
}
impl BrowserAuth {
    pub fn open(base: &Path) -> io::Result<Self> {
        let store = Store::open(base, "client-browser")?;
        let token = match store.read::<LocalRecord>()? {
            Some(record) if record.version == VERSION => Token::parse(&record.token)?,
            Some(_) => return Err(invalid()),
            None => {
                let token = Token::generate()?;
                store.write(&LocalRecord { version: VERSION, token: token.expose() })?;
                token
            }
        };
        Ok(Self { store, token })
    }
    pub(crate) fn token(&self) -> &Token { &self.token }
    pub(crate) fn rotate(&mut self) -> io::Result<()> {
        let token = Token::generate()?;
        self.store.write(&LocalRecord { version: VERSION, token: token.expose() })?;
        self.token = token;
        Ok(())
    }
}

/// Independent local MCP credential. Never sent to the compute peer.
pub struct LocalMcp {
    _store: Store,
    token: Token,
}

impl LocalMcp {
    pub fn open(base: &Path) -> io::Result<Self> {
        let store = Store::open(base, "client-mcp")?;
        let token = match store.read::<LocalRecord>()? {
            Some(record) if record.version == VERSION => Token::parse(&record.token)?,
            Some(_) => return Err(invalid()),
            None => {
                let token = Token::generate()?;
                store.write(&LocalRecord { version: VERSION, token: token.expose() })?;
                token
            }
        };
        Ok(Self { _store: store, token })
    }

    pub fn token(&self) -> &Token { &self.token }
}

#[cfg(test)]
mod host_store_tests {
    use super::*;
    #[test]
    fn independent_credentials_survive_restart_and_targeted_revocation() {
        let dir=tempfile::tempdir().unwrap();
        let a=Token::generate().unwrap();
        let b=Token::generate().unwrap();
        {
            let (store,_host)=HostStore::open(dir.path()).unwrap();
            store.enroll(&a).unwrap();
            store.enroll(&b).unwrap();
            assert!(store.enroll(&a).is_err());
        }
        {
            let (store,host)=HostStore::open(dir.path()).unwrap();
            assert_eq!(host.paired_devices().len(),2);
            host.revoke_device(&a.device_id(),||store.clear_device(&a.device_id())).unwrap();
        }
        let (_store,host)=HostStore::open(dir.path()).unwrap();
        assert_eq!(host.paired_devices(),vec![b.device_id()]);
    }
}
