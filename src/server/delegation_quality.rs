//! Descriptive outcome evidence from already-executed queue steps. No extra
//! inference, prompt inspection, timers or benchmark mutation.
use std::{collections::{BTreeMap,BTreeSet},fs,io,path::{Path,PathBuf},sync::{Arc,Mutex},time::{SystemTime,UNIX_EPOCH}};
use axum::{Json,Router,extract::{Query,State},http::StatusCode,routing::{get,post}};
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use super::{App,pi::Role,projects::queue::Status,providers::ModelRef};

const MAX_ROOTS:usize=2048;
const MAX_STEPS:usize=128;
pub(super) fn now_ms()->u64{u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis()).unwrap_or(u64::MAX)}

#[derive(Clone,Copy,Debug,Default,PartialEq,Eq,PartialOrd,Ord,Serialize,Deserialize)]
#[serde(rename_all="snake_case")]
pub(super) enum Category{Mechanical,Implementation,BugFix,Refactor,Review,#[default] Other}
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq,PartialOrd,Ord,Serialize,Deserialize)]
#[serde(rename_all="snake_case")]
pub(super) enum Complexity{Trivial,Simple,Moderate,Complex,#[default] Unknown}
#[derive(Clone,Copy,Debug,Default,Serialize,Deserialize)]
#[serde(default,deny_unknown_fields)]
pub(super) struct Classification{category:Category,complexity:Complexity}
impl Classification{
    pub(super) fn for_role(role:Option<Role>)->Self{
        Self{category:match role.unwrap_or(Role::Implement){Role::Implement=>Category::Implementation,Role::Fix=>Category::BugFix,Role::Review=>Category::Review},complexity:Complexity::Unknown}
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(rename_all="snake_case")]
pub(super) enum Stage{Root,Review,Fix,Launch}
#[derive(Clone,Copy,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(rename_all="snake_case")]
pub(super) enum Outcome{Completed,Failed,OomReported,Cancelled,Interrupted,ContextFull,OutputLimit,Blocked,Other}
impl Outcome{
    pub(super) fn from_status(status:Status,error:&str)->Self{match status{
        Status::Failed if ["out of memory","failed to allocate memory","cuda_error_out_of_memory","not enough memory"].iter().any(|needle|error.to_ascii_lowercase().contains(*needle))=>Self::OomReported,
        Status::Completed=>Self::Completed,Status::Failed=>Self::Failed,Status::Cancelled=>Self::Cancelled,
        Status::Interrupted=>Self::Interrupted,Status::ContextFull=>Self::ContextFull,Status::OutputLimit=>Self::OutputLimit,
        Status::Blocked=>Self::Blocked,_=>Self::Other}}
}
#[derive(Clone,Copy,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(rename_all="snake_case")]
pub(super) enum Verdict{Accepted,NeedsChanges,Rejected}
#[derive(Clone,Debug,Serialize,Deserialize)]
pub(super) struct Event{
    pub project_id:u64,pub root_id:u64,pub step_id:u64,pub model:String,pub stage:Stage,
    pub classification:Classification,pub status:Outcome,pub verdict:Option<Verdict>,pub context_tokens:Option<u32>,
    pub started_at_ms:u64,pub elapsed_ms:u64,
}
#[derive(Clone,Copy,Debug,Serialize,Deserialize)]
#[serde(rename_all="snake_case")]
pub(super) enum Source{Orchestrator,User}
#[derive(Clone,Copy,Debug,Serialize,Deserialize)]
#[serde(rename_all="snake_case")]
enum Check{Passed,Failed,NotRun}
#[derive(Clone,Debug,Serialize,Deserialize)]
struct Feedback{verdict:Verdict,at_ms:u64,checks:Option<Check>,#[serde(default,skip_serializing_if="Option::is_none")] check_evidence:Option<String>}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FeedbackInput{project_id:u64,root_id:u64,verdict:Verdict,checks:Option<Check>,check_evidence:Option<String>}
#[derive(Clone,Debug,Serialize,Deserialize)]
struct Root{
    root:Event,steps:Vec<Event>,orchestrator:Option<Feedback>,user:Option<Feedback>,
    #[serde(default)] root_attempts:u32,
    #[serde(default)] root_had_retry:bool,
    #[serde(default)] first_started_ms:u64,
}
impl Root{
    fn new(event:Event)->Self{Self{first_started_ms:event.started_at_ms,root:event,steps:vec![],orchestrator:None,user:None,root_attempts:1,root_had_retry:false}}
    fn reviews(&self)->impl Iterator<Item=&Event>{
        self.steps.iter().filter(|e|e.stage==Stage::Review&&e.verdict.is_some())
    }
    fn first_review(&self)->Option<Verdict>{self.reviews().next().and_then(|e|e.verdict)}
    fn latest_review(&self)->Option<Verdict>{self.reviews().last().and_then(|e|e.verdict)}
    fn fixes(&self)->impl Iterator<Item=&Event>{self.steps.iter().filter(|e|e.stage==Stage::Fix)}
    fn accepted_after_ms(&self)->Option<u64>{
        let accepted=self.reviews().filter(|e|e.verdict==Some(Verdict::Accepted)).last()?;
        Some(accepted.started_at_ms.saturating_add(accepted.elapsed_ms).saturating_sub(self.first_started_ms))
    }
}
#[derive(Default,Serialize)]
struct Summary{
    tasks:usize,completed_process:usize,technical_or_unconfirmed:usize,
    reviewed:usize,first_review_accepted:usize,first_review_needs_changes:usize,
    accepted_without_root_retry:usize,root_retried:usize,
    root_outcomes:BTreeMap<String,usize>,
    accepted_after_changes:usize,review_changes_unresolved:usize,
    correction_steps:usize,correction_completed:usize,changed_executor:usize,
    accepted_time_samples:usize,accepted_time_total_ms:u64,
    orchestrator_rated:usize,orchestrator_accepted:usize,user_rated:usize,user_accepted:usize,
    reported_checks_passed:usize,reported_checks_failed:usize,
}
impl Summary{
    fn add(&mut self,r:&Root){
        self.tasks+=1;
        let outcome=serde_json::to_value(r.root.status).ok().and_then(|v|v.as_str().map(str::to_owned)).unwrap_or_else(||"unknown".into());
        *self.root_outcomes.entry(outcome).or_default()+=1;
        if r.root_had_retry{self.root_retried+=1;}
        if r.root.status==Outcome::Completed{self.completed_process+=1;}
        if let Some(first)=r.first_review(){
            self.reviewed+=1;
            if first==Verdict::Accepted{
                self.first_review_accepted+=1;
                if !r.root_had_retry{self.accepted_without_root_retry+=1;}
            }
            if first==Verdict::NeedsChanges{
                self.first_review_needs_changes+=1;
                if r.latest_review()==Some(Verdict::Accepted){self.accepted_after_changes+=1;}else{self.review_changes_unresolved+=1;}
            }
        }else{self.technical_or_unconfirmed+=1;}
        self.correction_steps+=r.fixes().count();
        self.correction_completed+=r.fixes().filter(|e|e.status==Outcome::Completed).count();
        self.changed_executor+=usize::from(r.fixes().any(|e|e.model!=r.root.model));
        if let Some(ms)=r.accepted_after_ms(){self.accepted_time_samples+=1;self.accepted_time_total_ms=self.accepted_time_total_ms.saturating_add(ms);}
        if let Some(f)=&r.orchestrator{self.orchestrator_rated+=1;self.orchestrator_accepted+=usize::from(f.verdict==Verdict::Accepted);}
        if let Some(f)=&r.user{self.user_rated+=1;self.user_accepted+=usize::from(f.verdict==Verdict::Accepted);}
        // Separate explicit reports; one source never overwrites the other.
        for f in [&r.orchestrator,&r.user].into_iter().flatten(){
            self.reported_checks_passed+=usize::from(matches!(f.checks,Some(Check::Passed)));
            self.reported_checks_failed+=usize::from(matches!(f.checks,Some(Check::Failed)));
        }
    }
}
pub(super) struct Store{path:PathBuf,rows:Mutex<Vec<Root>>}
fn save(path:&Path,rows:&[Root])->io::Result<()>{
    let parent=path.parent().ok_or_else(||io::Error::other("Missing quality parent"))?;
    fs::create_dir_all(parent)?;
    let file=tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(file.as_file(),rows).map_err(io::Error::other)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(io::Error::other)?;
    Ok(())
}
impl Store{
    pub(super) fn load(path:PathBuf)->io::Result<Self>{
        let mut rows:Vec<Root>=match fs::read(&path){
            Ok(bytes)=>serde_json::from_slice(&bytes).map_err(io::Error::other)?,
            Err(e) if e.kind()==io::ErrorKind::NotFound=>vec![],
            Err(e)=>return Err(e),
        };
        if rows.len()>MAX_ROOTS{rows.drain(..rows.len()-MAX_ROOTS);}
        Ok(Self{path,rows:Mutex::new(rows)})
    }
    pub(super) fn record(&self,event:Event,enabled:bool)->io::Result<()>{
        if !enabled{return Ok(());}
        let mut rows=self.rows.lock().map_err(|e|io::Error::other(e.to_string()))?;
        let mut next=rows.clone();
        let pos=next.iter().position(|r|r.root.project_id==event.project_id&&r.root.root_id==event.root_id);
        if event.stage==Stage::Root{
            if let Some(i)=pos{
                let r=&mut next[i];
                if r.root.started_at_ms==event.started_at_ms{return Ok(());}
                r.root_attempts=r.root_attempts.saturating_add(1);r.root_had_retry=true;
                r.root=event;
            }else{next.push(Root::new(event));}
        }else if let Some(i)=pos{
            let r=&mut next[i];
            if let Some(step)=r.steps.iter_mut().find(|e|e.step_id==event.step_id){
                if step.started_at_ms==event.started_at_ms{return Ok(());}
                *step=event;
            }else if r.steps.len()<MAX_STEPS{r.steps.push(event);}
            else{return Ok(());}
        }else{return Ok(());} // no retroactive or post-reset root recreation
        if next.len()>MAX_ROOTS{next.remove(0);}
        save(&self.path,&next)?;*rows=next;Ok(())
    }
    pub(super) fn feedback(&self,input:FeedbackInput,source:Source)->io::Result<()>{
        let mut rows=self.rows.lock().map_err(|e|io::Error::other(e.to_string()))?;
        let mut next=rows.clone();
        let root=next.iter_mut().find(|r|r.root.project_id==input.project_id&&r.root.root_id==input.root_id)
            .ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"No recorded delegation root"))?;
        if root.root.status!=Outcome::Completed{return Err(io::Error::new(io::ErrorKind::InvalidInput,"Only a completed worker output may be evaluated"));}
        let evidence=input.check_evidence.map(|s|s.trim().to_owned());
        if evidence.as_ref().is_some_and(|s|s.len()>500)
            || (matches!(input.checks,Some(Check::Passed|Check::Failed))&&evidence.as_ref().is_none_or(|s|s.is_empty())){
            return Err(io::Error::new(io::ErrorKind::InvalidInput,"Reported checks require actual short evidence (up to 500 bytes)"));
        }
        let f=Some(Feedback{verdict:input.verdict,at_ms:now_ms(),checks:input.checks,check_evidence:evidence});
        match source{Source::Orchestrator=>root.orchestrator=f,Source::User=>root.user=f}
        save(&self.path,&next)?;*rows=next;Ok(())
    }
    pub(super) fn export(&self,model:Option<&str>,strata:Option<bool>,details:bool)->Value{
        let Ok(rows)=self.rows.lock()else{return json!({"models":{},"recent":[]});};
        let selected=rows.iter().filter(|r|model.is_none_or(|m|m==r.root.model)
            &&strata.is_none_or(|s|r.root.model.starts_with("rustingstrata::")==s)).collect::<Vec<_>>();
        let mut models:BTreeMap<&str,Summary>=BTreeMap::new();
        let mut categories:BTreeMap<(&str,Category,Complexity),Summary>=BTreeMap::new();
        for r in &selected{
            models.entry(&r.root.model).or_default().add(r);
            categories.entry((&r.root.model,r.root.classification.category,r.root.classification.complexity)).or_default().add(r);
        }
        let by_category=categories.into_iter().map(|((model,category,complexity),summary)|json!({"model":model,"category":category,"complexity":complexity,"summary":summary})).collect::<Vec<_>>();
        let recent=if details{selected.iter().rev().take(50).map(|r|{
            let fix_models=r.fixes().map(|e|e.model.as_str()).collect::<BTreeSet<_>>();
            json!({"project_id":r.root.project_id,"root_id":r.root.root_id,"model":r.root.model,"classification":r.root.classification,
                "status":r.root.status,"context_tokens":r.root.context_tokens,"root_attempts":r.root_attempts,
                "first_review":r.first_review(),"latest_review":r.latest_review(),"correction_steps":r.fixes().count(),
                "fix_models":fix_models,"accepted_after_ms":r.accepted_after_ms(),"orchestrator":r.orchestrator,"user":r.user,
                "local_startup":r.steps.iter().filter(|e|e.stage==Stage::Launch).last().and_then(|e|e.verdict),
                "reviewers":r.reviews().map(|e|e.model.as_str()).collect::<BTreeSet<_>>(),"started_at_ms":r.first_started_ms})
        }).collect::<Vec<_>>()}else{vec![]};
        json!({"models":models,"by_category":by_category,"recent":recent,"retention_roots":MAX_ROOTS,
            "scope":"observed queued tasks since collection began; local reviewer verdicts and explicit feedback are separate; not calibrated success probabilities"})
    }
    pub(super) fn reset(&self,model:Option<&str>)->io::Result<()>{
        let mut rows=self.rows.lock().map_err(|e|io::Error::other(e.to_string()))?;
        let next=rows.iter().filter(|r|model.is_some_and(|m|m!=r.root.model)).cloned().collect::<Vec<_>>();
        save(&self.path,&next)?;*rows=next;Ok(())
    }
}
#[derive(Deserialize)]
struct Filter{model:Option<String>}
pub(super) fn routes()->Router<Arc<App>>{
    Router::new().route("/model/delegation-quality",get(read))
        .route("/model/delegation-quality/feedback",post(user_feedback))
        .route("/model/delegation-quality/reset",post(reset))
}
async fn read(State(app):State<Arc<App>>,Query(filter):Query<Filter>)->Result<Json<Value>,StatusCode>{
    if filter.model.as_deref().is_some_and(|m|ModelRef::parse(m).is_err()){return Err(StatusCode::BAD_REQUEST);}
    Ok(Json(app.delegation_quality.export(filter.model.as_deref(),None,true)))
}
async fn user_feedback(State(app):State<Arc<App>>,Json(input):Json<FeedbackInput>)->Result<StatusCode,(StatusCode,String)>{
    app.delegation_quality.feedback(input,Source::User).map_err(|e|(StatusCode::BAD_REQUEST,e.to_string()))?;
    app.task.send_modify(crate::run::Snapshot::model_record_changed);
    Ok(StatusCode::NO_CONTENT)
}
async fn reset(State(app):State<Arc<App>>,Json(filter):Json<Filter>)->Result<StatusCode,(StatusCode,String)>{
    if filter.model.as_deref().is_some_and(|m|ModelRef::parse(m).is_err()){return Err((StatusCode::BAD_REQUEST,"Invalid model".into()));}
    let _admission=app.context_admission.lock().await;
    if app.task.borrow().busy(){return Err((StatusCode::CONFLICT,"Wait for active work before clearing quality statistics".into()));}
    app.delegation_quality.reset(filter.model.as_deref()).map_err(|e|(StatusCode::INTERNAL_SERVER_ERROR,e.to_string()))?;
    app.task.send_modify(crate::run::Snapshot::model_record_changed);
    Ok(StatusCode::NO_CONTENT)
}
