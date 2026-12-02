//! Bounded task statistics. An active-only sampler shares the dashboard's
//! telemetry cache. No generation requests or per-sample disk writes.
use std::{collections::BTreeMap, fs, io, path::PathBuf, sync::{Arc,Mutex}, time::{Instant,SystemTime,UNIX_EPOCH}};
use axum::{Json,Router,extract::{Query,State},http::StatusCode,routing::{get,post}};
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use crate::{benchmark::{self,AgentUsage},context::{self,ResourceLimits},ollama,telemetry};
use super::{App,providers::ModelRef};

const HISTORY:usize=20;
const MAX_CONFIGS:usize=512;
const MIB:u64=1<<20;
const MAX_OOM_AGE:u64=7*24*60*60;

#[derive(Clone,Debug,Serialize,Deserialize,PartialEq)]
struct Key {
    model:String,
    identity:Option<String>,
    context_tokens:u32,
    thinking:Option<ollama::Think>,
    code_mode:bool,
    concurrent:bool,
    daemon_slots:usize,
}
#[derive(Clone,Debug,Default,Serialize,Deserialize)]
#[serde(default)]
struct Observation {
    at:u64,
    elapsed_ms:u64,
    status:String,
    samples:u32,
    runner_gpu_bytes:Option<u64>,
    runner_ram_bytes:Option<u64>,
    system_gpu_peak_bytes:Option<u64>,
    system_ram_peak_bytes:Option<u64>,
    start_gpu_budget:Option<u64>,
    start_ram_budget:Option<u64>,
    output_tokens:Option<u64>,
    peak_input_tokens:Option<u64>,
    observed_context_tokens:Option<u64>,
    effective_output_tokens_per_second:Option<f64>,
}
#[derive(Clone,Debug,Serialize,Deserialize)]
struct Profile {
    key:Key,
    runs:u64,
    successful:u64,
    oom:u64,
    total_elapsed_ms:u64,
    last_seen:u64,
    observations:Vec<Observation>,
}
struct Active {
    key:Key,
    start:Instant,
    last_sample:Option<Instant>,
    observed:Observation,
}
#[derive(Default)]
struct Data {
    profiles:Vec<Profile>,
    active:BTreeMap<u64,Active>,
}
pub(super) struct Store {
    path:PathBuf,
    data:Mutex<Data>,
}
fn now()->u64 {SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()}
fn peak(a:&mut Option<u64>, b:Option<u64>) {
    if let Some(b)=b {*a=Some(a.map_or(b,|a|a.max(b)));}
}
fn oom_reported(error:&str)->bool {
    let e=error.to_ascii_lowercase();
    ["out of memory","cuda_error_out_of_memory","failed to allocate memory","not enough memory","insufficient memory","cannot allocate memory","cuda error: out of memory","недостаточно памяти"]
        .iter().any(|needle|e.contains(*needle))
}
impl Store {
    pub(super) fn load(path:PathBuf)->io::Result<Self> {
        let mut profiles:Vec<Profile>=match fs::read(&path) {
            Ok(bytes)=>serde_json::from_slice(&bytes).map_err(io::Error::other)?,
            Err(error) if error.kind()==io::ErrorKind::NotFound=>Vec::new(),
            Err(error)=>return Err(error),
        };
        profiles.sort_by_key(|p|p.last_seen);
        if profiles.len()>MAX_CONFIGS {profiles.drain(..profiles.len()-MAX_CONFIGS);}
        for p in &mut profiles {if p.observations.len()>HISTORY {p.observations.drain(..p.observations.len()-HISTORY);}}
        Ok(Self{path,data:Mutex::new(Data{profiles,active:BTreeMap::new()})})
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn begin(&self,id:u64,model:&str,tokens:u32,identity:Option<String>,think:Option<&ollama::Think>,
        code_mode:bool,concurrent:bool,baseline:Option<&telemetry::Metrics>,limits:ResourceLimits) {
        let Ok(mut data)=self.data.lock() else{return;};
        let concurrent=concurrent || !data.active.is_empty();
        if concurrent {
            for a in data.active.values_mut(){a.key.concurrent=true;}
        }
        let mut observed=Observation::default();
        if let Some(metrics)=baseline {
            if let [gpu]=metrics.gpus.as_slice() {
                observed.start_gpu_budget=gpu.vram.as_ref().map(|v|context::gpu_budget(limits.vram_available(v.total,v.used,0),1));
            }
            observed.start_ram_budget=metrics.ram.as_ref().map(|r|limits.ram_budget(r.total,r.used));
        }
        data.active.insert(id,Active{
            key:Key{model:model.into(),identity,context_tokens:tokens,thinking:think.cloned(),code_mode,concurrent,
                daemon_slots:if model.starts_with("rustingstrata::"){1}else{context::daemon_slots()}},
            start:Instant::now(),last_sample:None,observed,
        });
    }
    pub(super) fn has_active(&self) -> bool {
        self.data.lock().is_ok_and(|data| !data.active.is_empty())
    }

    pub(super) fn observe(&self,at:Instant,metrics:&telemetry::Metrics,concurrent:bool) {
        let Ok(mut data)=self.data.lock() else{return;};
        if data.active.is_empty(){return;}
        let concurrent=concurrent||data.active.len()>1;
        for a in data.active.values_mut() {
            if concurrent {a.key.concurrent=true;}
            if at<a.start || a.last_sample.is_some_and(|last|last>=at){continue;}
            a.last_sample=Some(at);
            a.observed.samples=a.observed.samples.saturating_add(1);
            if let [gpu]=metrics.gpus.as_slice(){peak(&mut a.observed.system_gpu_peak_bytes,gpu.vram.as_ref().map(|v|v.used));}
            peak(&mut a.observed.system_ram_peak_bytes,metrics.ram.as_ref().map(|r|r.used));
            // Device-wide memory includes browser/OS/other models. It is
            // diagnostic only. Ollama's exact runner report can raise an
            // estimate when its model, context and live identity match.
            if a.key.concurrent || a.key.model.starts_with("rustingstrata::"){continue;}
            let Some(identity)=benchmark::current_runtime_identity(metrics,&a.key.model) else{continue;};
            if a.key.identity.as_ref()!=Some(&identity){continue;}
            let Some(loaded)=metrics.models.as_ref() else{continue;};
            let mut matching=loaded.iter().filter(|runner|ollama::same_model(&runner.name,&a.key.model)
                && runner.context_length==Some(u64::from(a.key.context_tokens)));
            let Some(runner)=matching.next() else{continue;};
            if matching.next().is_some(){continue;}
            if let (Some(v),Some(total))=(runner.size_vram,runner.size) {
                if v<=total{
                    peak(&mut a.observed.runner_gpu_bytes,Some(v));
                    peak(&mut a.observed.runner_ram_bytes,Some(total-v));
                }
            }
        }
    }
    pub(super) fn outcome(&self,id:u64,error:Option<&str>,usage:Option<&AgentUsage>,context:Option<u64>) {
        let Ok(mut data)=self.data.lock() else{return;};
        let Some(a)=data.active.get_mut(&id) else{return;};
        a.observed.status=if error.is_some_and(oom_reported){"oom_reported"}else if error.is_some(){"failed"}else{"completed"}.into();
        a.observed.output_tokens=usage.and_then(|u|u.output_tokens);
        a.observed.peak_input_tokens=usage.and_then(|u|u.peak_input_tokens);
        a.observed.observed_context_tokens=context;
    }
    pub(super) fn finish(&self,id:u64,success:bool,cancelled:bool)->bool {
        let Ok(mut data)=self.data.lock() else{return false;};
        let Some(mut a)=data.active.remove(&id) else{return false;};
        let o=&mut a.observed;
        o.at=now();
        o.elapsed_ms=u64::try_from(a.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        if cancelled{o.status="cancelled".into();}
        else if success{o.status="completed".into();}
        else if o.status!="oom_reported"{o.status="failed".into();}
        o.effective_output_tokens_per_second=o.output_tokens.filter(|_|o.elapsed_ms>0)
            .map(|n|1000.0*n as f64/o.elapsed_ms as f64);
        if a.key.concurrent {o.runner_gpu_bytes=None;o.runner_ram_bytes=None;}
        let index=data.profiles.iter().position(|p|p.key==a.key);
        let mut p=index.map(|i|data.profiles.remove(i)).unwrap_or(Profile{
            key:a.key,runs:0,successful:0,oom:0,total_elapsed_ms:0,last_seen:0,observations:Vec::new()
        });
        p.runs=p.runs.saturating_add(1);
        p.successful=p.successful.saturating_add(if success&&!cancelled{1}else{0});
        p.oom=p.oom.saturating_add(if o.status=="oom_reported"{1}else{0});
        p.total_elapsed_ms=p.total_elapsed_ms.saturating_add(o.elapsed_ms);
        p.last_seen=o.at;
        p.observations.push(a.observed);
        if p.observations.len()>HISTORY {p.observations.remove(0);}
        data.profiles.push(p);
        if data.profiles.len()>MAX_CONFIGS {data.profiles.remove(0);}
        if let Err(error)=lyra_workspace::storage::write_json(&self.path,&data.profiles){eprintln!("Could not save runtime profiles: {error}");}
        true
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn adjust(&self,model:&str,identity:&str,tokens:u32,think:Option<&ollama::Think>,code_mode:bool,
        gpu_budget:u64,ram_budget:u64,mut gpu:u64,mut ram:u64)->(u64,u64) {
        let Ok(data)=self.data.lock() else{return(gpu,ram);};
        let slots=if model.starts_with("rustingstrata::"){1}else{context::daemon_slots()};
        for p in data.profiles.iter().filter(|p|p.key.model==model&&p.key.identity.as_deref()==Some(identity)
            && p.key.context_tokens==tokens && p.key.thinking.as_ref()==think && p.key.code_mode==code_mode
            && !p.key.concurrent && p.key.daemon_slots==slots) {
            for o in &p.observations {
                if o.observed_context_tokens!=Some(u64::from(tokens)){continue;}
                // Never decrease a benchmark-derived requirement. Reported
                // runner sizes do not prove a full window will fit.
                if let Some(v)=o.runner_gpu_bytes.filter(|v|*v>gpu){gpu=v.saturating_add(128*MIB);}
                if let Some(r)=o.runner_ram_bytes.filter(|r|*r>ram){ram=r.saturating_add(128*MIB);}
            }
            if let Some(o)=p.observations.iter().rev().find(|o|matches!(o.status.as_str(),"completed"|"oom_reported")) {
                if o.status=="oom_reported" && now().saturating_sub(o.at)<=MAX_OOM_AGE
                    && o.start_gpu_budget.is_some_and(|v|gpu_budget<=v.saturating_add(256*MIB))
                    && o.start_ram_budget.is_some_and(|v|ram_budget<=v.saturating_add(512*MIB)) {
                    return(u64::MAX,u64::MAX);
                }
            }
        }
        (gpu,ram)
    }
    pub(super) fn export(&self,model:Option<&str>)->Value {
        let Ok(data)=self.data.lock()else{return json!([]);};
        let profiles:Vec<_>=data.profiles.iter().filter(|p|model.is_none_or(|m|m==p.key.model)).collect();
        json!(profiles)
    }
    pub(super) fn export_provider(&self,strata:Option<bool>)->Value {
        let Ok(data)=self.data.lock()else{return json!([]);};
        let profiles:Vec<_>=data.profiles.iter().filter(|p|strata.is_none_or(|s|p.key.model.starts_with("rustingstrata::")==s)).collect();
        json!(profiles)
    }
    fn reset(&self,model:Option<&str>)->io::Result<()> {
        let mut data=self.data.lock().map_err(|e|io::Error::other(e.to_string()))?;
        let next:Vec<_>=data.profiles.iter().filter(|p|model.is_some_and(|m|m!=p.key.model)).cloned().collect();
        lyra_workspace::storage::write_json(&self.path,&next)?;
        data.profiles=next;
        Ok(())
    }
}
// No catalog registration, model loading or inference. Reuse the same
// four-second cache as ordinary telemetry; disabled/idle runs make no probes.
pub(super) async fn sample_active(app: Arc<App>) {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(4));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticker.tick().await;
        if app.task.borrow().closed() { break; }
        if app.resources.limits().collect_runtime && app.runtime_profiles.has_active() {
            super::runtime::sample_metrics(&app, false).await;
        }
    }
}

#[derive(Deserialize)]
struct Filter {model:Option<String>}
pub(super) fn routes()->Router<Arc<App>>{
    Router::new().route("/model/runtime-profiles",get(read))
        .route("/model/runtime-profiles/reset",post(reset))
}
async fn read(State(app):State<Arc<App>>,Query(filter):Query<Filter>)->Result<Json<Value>,StatusCode>{
    if filter.model.as_deref().is_some_and(|m|ModelRef::parse(m).is_err()){return Err(StatusCode::BAD_REQUEST);}
    Ok(Json(app.runtime_profiles.export(filter.model.as_deref())))
}
async fn reset(State(app):State<Arc<App>>,Json(filter):Json<Filter>)->Result<StatusCode,(StatusCode,String)>{
    if filter.model.as_deref().is_some_and(|m|ModelRef::parse(m).is_err()){return Err((StatusCode::BAD_REQUEST,"Invalid model".into()));}
    let _admission=app.context_admission.lock().await;
    if app.other_scope_busy() || app.task.borrow().busy(){return Err((StatusCode::CONFLICT,"Wait for active work before clearing statistics".into()));}
    app.runtime_profiles.reset(filter.model.as_deref()).map_err(|e|(StatusCode::INTERNAL_SERVER_ERROR,e.to_string()))?;
    app.delegation_quality.reset(filter.model.as_deref()).map_err(|e|(StatusCode::INTERNAL_SERVER_ERROR,e.to_string()))?;
    app.task.send_modify(crate::run::Snapshot::model_record_changed);
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn bounded_history_persist_reset_and_no_samples_invented(){
        let dir=tempfile::tempdir().unwrap();let path=dir.path().join("profiles.json");
        let store=Store::load(path.clone()).unwrap();
        for id in 0..25{
            store.begin(id,"qwen",4096,Some("identity".into()),None,false,false,None,ResourceLimits::default());
            assert!(store.finish(id,true,false));
        }
        let data=store.export(Some("qwen"));
        assert_eq!(data[0]["runs"],25);
        assert_eq!(data[0]["observations"].as_array().unwrap().len(),20);
        assert_eq!(data[0]["observations"][0]["samples"],0);
        assert!(data[0]["observations"][0]["runner_gpu_bytes"].is_null());
        let reload=Store::load(path).unwrap();
        assert_eq!(reload.export(None),data);
        reload.reset(Some("qwen")).unwrap();
        assert_eq!(reload.export(None),json!([]));
    }
    #[test]
    fn passive_estimate_never_decreases_and_separates_identity_and_concurrency(){
        let dir=tempfile::tempdir().unwrap();
        let store=Store::load(dir.path().join("profiles.json")).unwrap();
        store.begin(1,"qwen",4096,Some("a".into()),None,false,false,None,ResourceLimits::default());
        {
            let mut data=store.data.lock().unwrap();
            let a=data.active.get_mut(&1).unwrap();
            a.observed.runner_gpu_bytes=Some(900*MIB);
            a.observed.runner_ram_bytes=Some(100*MIB);
            a.observed.observed_context_tokens=Some(4096);
        }
        store.finish(1,true,false);
        assert_eq!(store.adjust("qwen","a",4096,None,false,0,0,800*MIB,200*MIB),(1028*MIB,200*MIB));
        assert_eq!(store.adjust("qwen","b",4096,None,false,0,0,800*MIB,200*MIB),(800*MIB,200*MIB));
        store.begin(2,"qwen",8192,Some("a".into()),None,false,false,None,ResourceLimits::default());
        store.begin(3,"other",8192,None,None,false,false,None,ResourceLimits::default());
        store.finish(2,true,false);
        assert_eq!(store.export(Some("qwen"))[1]["key"]["concurrent"],true);
    }
    #[test]
    fn oom_is_conditional_not_a_permanent_speed_rejection(){
        let dir=tempfile::tempdir().unwrap();let store=Store::load(dir.path().join("profiles.json")).unwrap();
        store.begin(1,"rustingstrata::qwen",4096,Some("a".into()),None,false,false,None,ResourceLimits::default());
        {let mut data=store.data.lock().unwrap();let o=&mut data.active.get_mut(&1).unwrap().observed;
         o.start_gpu_budget=Some(1000*MIB);o.start_ram_budget=Some(2000*MIB);}
        store.outcome(1,Some("CUDA out of memory"),None,None);
        store.finish(1,false,false);
        assert_eq!(store.adjust("rustingstrata::qwen","a",4096,None,false,1000*MIB,2000*MIB,1,1),(u64::MAX,u64::MAX));
        assert_eq!(store.adjust("rustingstrata::qwen","a",4096,None,false,1500*MIB,2000*MIB,1,1),(1,1));
    }
}
