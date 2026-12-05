//! Password-protected portable secrets; no device identity or session token.
use base64::{Engine as _,engine::general_purpose::STANDARD};
use ring::{aead,pbkdf2};
use serde::{Deserialize,Serialize,de::DeserializeOwned};
use std::{io,num::NonZeroU32};
use zeroize::Zeroizing;

const ROUNDS:u32=600_000;
const LIMIT:usize=1024*1024;
fn invalid()->io::Error{io::Error::other("Неверный пароль, повреждённый архив или изменённые настройки подключения")}
pub(super) fn valid_password(password:&str)->bool{
    (12..=1024).contains(&password.len())&&!password.contains('\0')
}
#[derive(Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Sealed{
    version:u32,salt:String,nonce:String,ciphertext:String,
}
fn key(password:&str,salt:&[u8])->io::Result<aead::LessSafeKey>{
    if !valid_password(password){return Err(io::Error::other("Пароль должен содержать не менее 12 символов ASCII или 12 байт UTF-8 (максимум 1024 байта)"))}
    let mut bytes=Zeroizing::new([0u8;32]);
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256,NonZeroU32::new(ROUNDS).expect("fixed rounds"),salt,password.as_bytes(),&mut *bytes);
    Ok(aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM,&*bytes).map_err(|_|invalid())?))
}
impl Sealed{
    pub(super) fn encrypt<T:Serialize>(value:&T,password:&str,aad:&[u8])->io::Result<Self>{
        let mut salt=[0u8;16];let mut nonce=[0u8;12];
        getrandom::fill(&mut salt).map_err(|_|invalid())?;
        getrandom::fill(&mut nonce).map_err(|_|invalid())?;
        let mut bytes=Zeroizing::new(serde_json::to_vec(value)?);
        if bytes.len()>LIMIT{return Err(io::Error::other("Секреты превышают лимит архива"))}
        key(password,&salt)?.seal_in_place_append_tag(aead::Nonce::assume_unique_for_key(nonce),aead::Aad::from(aad),&mut *bytes).map_err(|_|invalid())?;
        Ok(Self{version:1,salt:STANDARD.encode(salt),nonce:STANDARD.encode(nonce),ciphertext:STANDARD.encode(&*bytes)})
    }
    pub(super) fn decrypt<T:DeserializeOwned>(&self,password:&str,aad:&[u8])->io::Result<T>{
        if self.version!=1||self.salt.len()!=24||self.nonce.len()!=16||self.ciphertext.len()>(LIMIT+16).div_ceil(3)*4{return Err(invalid())}
        let salt=STANDARD.decode(&self.salt).map_err(|_|invalid())?;
        if salt.len()!=16{return Err(invalid())}
        let nonce:[u8;12]=STANDARD.decode(&self.nonce).map_err(|_|invalid())?.try_into().map_err(|_|invalid())?;
        let mut bytes=Zeroizing::new(STANDARD.decode(&self.ciphertext).map_err(|_|invalid())?);
        if bytes.len()>LIMIT+16{return Err(invalid())}
        let plain=key(password,&salt)?.open_in_place(aead::Nonce::assume_unique_for_key(nonce),aead::Aad::from(aad),&mut bytes[..]).map_err(|_|invalid())?;
        serde_json::from_slice(plain).map_err(|_|invalid())
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn roundtrip_and_authentication(){
        let value=serde_json::json!({"key":"test-secret"});
        let password="long-test-password";
        let a=Sealed::encrypt(&value,password,b"provider metadata").unwrap();
        let b=Sealed::encrypt(&value,password,b"provider metadata").unwrap();
        assert_ne!(a.ciphertext,b.ciphertext);
        assert!(!serde_json::to_string(&a).unwrap().contains("test-secret"));
        assert_eq!(a.decrypt::<serde_json::Value>(password,b"provider metadata").unwrap(),value);
        assert!(a.decrypt::<serde_json::Value>("wrong-password",b"provider metadata").is_err());
        assert!(a.decrypt::<serde_json::Value>(password,b"changed metadata").is_err());
        let mut corrupt=a;corrupt.ciphertext.replace_range(..1,if corrupt.ciphertext.starts_with('A'){"B"}else{"A"});
        assert!(corrupt.decrypt::<serde_json::Value>(password,b"provider metadata").is_err());
    }
}
