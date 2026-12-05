//! Owner-selected local ComfyUI connection. Discovery only: no prompt
//! submission, arbitrary HTTP proxy, model loading or execution privileges.
use std::{io::{self,Read},time::Duration};
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
const MAX_RESPONSE:usize=256*1024;
#[derive(Clone,Copy,Debug,Serialize,Deserialize,PartialEq,Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Config{pub enabled:bool,pub port:u16}
impl Default for Config{fn default()->Self{Self{enabled:false,port:8188}}}
impl Config{
    pub(super) fn validate(self)->io::Result<Self>{
        if self.port==0{return Err(io::Error::other("ComfyUI port must be nonzero"))}
        Ok(self)
    }
}
fn read_endpoint(agent:&ureq::Agent,port:u16,endpoint:&str)->io::Result<Value>{
    let response=agent.get(&format!("http://127.0.0.1:{port}/{endpoint}")).set("Accept","application/json").call()
        .map_err(|_|io::Error::other("ComfyUI unavailable or HTTP request failed"))?;
    if response.status()!=200{return Err(io::Error::other("Unexpected ComfyUI response status"))}
    let mut bytes=Vec::new();
    response.into_reader().take((MAX_RESPONSE+1) as u64).read_to_end(&mut bytes)?;
    if bytes.len()>MAX_RESPONSE{return Err(io::Error::other("ComfyUI response exceeded discovery limit"))}
    serde_json::from_slice(&bytes).map_err(|_|io::Error::other("Invalid ComfyUI JSON response"))
}
fn stats(value:&Value)->io::Result<Value>{
    let system=value["system"].as_object().ok_or_else(||io::Error::other("Missing ComfyUI system information"))?;
    let devices=value["devices"].as_array().filter(|v|v.len()<=32).ok_or_else(||io::Error::other("Invalid ComfyUI device list"))?;
    let version=system.get("comfyui_version").and_then(Value::as_str).filter(|s|!s.is_empty()&&s.len()<=128&&!s.chars().any(char::is_control))
        .ok_or_else(||io::Error::other("Missing ComfyUI version"))?;
    let total=system.get("ram_total").and_then(Value::as_u64).ok_or_else(||io::Error::other("Missing RAM total"))?;
    let free=system.get("ram_free").and_then(Value::as_u64).filter(|n|*n<=total).ok_or_else(||io::Error::other("Invalid RAM free"))?;
    let mut result=Vec::new();
    for device in devices{
        let name=device["name"].as_str().filter(|s|!s.is_empty()&&s.len()<=512&&!s.chars().any(char::is_control)).ok_or_else(||io::Error::other("Invalid ComfyUI device name"))?;
        let kind=device["type"].as_str().filter(|s|s.len()<=64&&!s.chars().any(char::is_control)).ok_or_else(||io::Error::other("Invalid ComfyUI device type"))?;
        let total=device["vram_total"].as_u64().ok_or_else(||io::Error::other("Invalid VRAM total"))?;
        let free=device["vram_free"].as_u64().filter(|n|*n<=total).ok_or_else(||io::Error::other("Invalid VRAM free"))?;
        result.push(json!({"name":name,"type":kind,"vram_total":total,"vram_free":free}));
    }
    Ok(json!({"version":version,"ram_total":total,"ram_free":free,"devices":result}))
}
pub(super) fn probe(config:Config)->io::Result<Value>{
    config.validate()?;
    if !config.enabled{return Err(io::Error::other("ComfyUI connection is disabled"))}
    let agent=ureq::AgentBuilder::new().try_proxy_from_env(false).redirects(0)
        .timeout_connect(Duration::from_secs(2)).timeout(Duration::from_secs(5)).build();
    let mut info=stats(&read_endpoint(&agent,config.port,"system_stats")?)?;
    // GET /prompt is queue metadata only, not POST /prompt generation.
    let queue=read_endpoint(&agent,config.port,"prompt")?;
    info["queue_remaining"]=json!(queue["exec_info"]["queue_remaining"].as_u64().ok_or_else(||io::Error::other("Invalid ComfyUI queue information"))?);
    Ok(info)
}
#[cfg(test)]
mod tests{
    use super::*;
    use std::{net::TcpListener,io::{BufRead,BufReader,Write},thread};
    fn fixture()->Value{json!({"system":{"comfyui_version":"0.3.0","ram_total":32,"ram_free":16,"argv":["private/path"]},"devices":[{"name":"GPU","type":"cuda","vram_total":12,"vram_free":8,"index":0}]})}
    #[test]fn comfy_probe_reads_only_fixed_routes_and_filters_private_fields(){
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        let port=listener.local_addr().unwrap().port();
        let worker=thread::spawn(move||{
            for (route,body) in [("/system_stats",fixture()),("/prompt",json!({"exec_info":{"queue_remaining":2}}))]{
                let (mut socket,_)=listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut reader=BufReader::new(&mut socket);
                let mut line=String::new();reader.read_line(&mut line).unwrap();
                assert_eq!(line.trim(),format!("GET {route} HTTP/1.1"));
                loop{line.clear();if reader.read_line(&mut line).unwrap()==0||line.trim().is_empty(){break}}
                let body=body.to_string();
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
            }
        });
        let result=probe(Config{enabled:true,port}).unwrap();
        worker.join().unwrap();
        assert_eq!(result["version"],"0.3.0");assert_eq!(result["queue_remaining"],2);
        assert_eq!(result["devices"][0]["vram_free"],8);
        assert!(!result.to_string().contains("private/path"));
    }
    #[test]fn comfy_probe_rejects_disabled_invalid_and_unrelated_services(){
        assert!(probe(Config::default()).is_err());
        assert!(Config{enabled:true,port:0}.validate().is_err());
        assert!(stats(&json!({"ok":true})).is_err());
        assert!(serde_json::from_value::<Config>(json!({"enabled":true,"port":8188,"url":"http://example.org"})).is_err());
        let mut bad=fixture();bad["system"]["ram_free"]=json!(33);
        assert!(stats(&bad).is_err());
    }
}
