//! Descriptive outcome evidence from already-executed queue steps. No extra
//! inference, prompt inspection, timers or benchmark mutation.
use std::{collections::{BTreeMap,BTreeSet},fs,io,path::{Path,PathBuf},sync::{Arc,Mutex},time::{SystemTime,UNIX_EPOCH}};
use axum::{Json,Router,extract::{Query,State},http::StatusCode,routing::{get,post}};
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use super::{App,pi::Role,projects::queue::Status,providers::ModelRef};

const MAX_ROOTS:usize=2048;
const MAX_STEPS:usize=128;
const MAX_EVENTS:usize=8192;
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
pub(super) enum Verdict{Accepted,NeedsChanges,Rejected,NotComparable}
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
    #[serde(default)] earlier_root_outcomes:BTreeMap<String,usize>,
}
impl Root{
    fn new(event:Event)->Self{Self{first_started_ms:event.started_at_ms,root:event,steps:vec![],orchestrator:None,user:None,root_attempts:1,root_had_retry:false,earlier_root_outcomes:BTreeMap::new()}}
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
fn outcome_key(outcome:Outcome)->String{
    serde_json::to_value(outcome).ok().and_then(|v|v.as_str().map(str::to_owned)).unwrap_or_else(||"unknown".into())
}
fn bound(rows:&mut Vec<Root>){
    for row in rows.iter_mut(){
        if row.steps.len()>MAX_STEPS{row.steps.truncate(MAX_STEPS);}
    }
    let mut total=rows.iter().map(|r|r.steps.len()+1).sum::<usize>();
    let mut remove=0;
    while remove<rows.len()&&(rows.len()-remove>MAX_ROOTS||total>MAX_EVENTS){
        total=total.saturating_sub(rows[remove].steps.len()+1);
        remove+=1;
    }
    rows.drain(..remove);
}
#[derive(Default,Serialize)]
struct Summary{
    tasks:usize,completed_process:usize,technical_or_unconfirmed:usize,
    reviewed:usize,first_review_accepted:usize,first_review_needs_changes:usize,
    accepted_without_root_retry:usize,root_retried:usize,
    root_outcomes:BTreeMap<String,usize>,
    root_attempt_outcomes:BTreeMap<String,usize>,review_runs_without_verdict:usize,follow_up_outcomes:BTreeMap<String,usize>,
    accepted_after_changes:usize,review_changes_unresolved:usize,
    correction_steps:usize,correction_completed:usize,changed_executor:usize,
    accepted_time_samples:usize,accepted_time_total_ms:u64,
    orchestrator_rated:usize,orchestrator_accepted:usize,user_rated:usize,user_accepted:usize,
    orchestrator_not_comparable:usize,user_not_comparable:usize,excluded_from_review_quality:usize,
    reported_checks_passed:usize,reported_checks_failed:usize,
    orchestrator_checks_passed:usize,orchestrator_checks_failed:usize,user_checks_passed:usize,user_checks_failed:usize,
}
impl Summary{
    fn add(&mut self,r:&Root){
        self.tasks+=1;
        let outcome=outcome_key(r.root.status);
        *self.root_outcomes.entry(outcome.clone()).or_default()+=1;
        *self.root_attempt_outcomes.entry(outcome).or_default()+=1;
        for (outcome,count) in &r.earlier_root_outcomes{*self.root_attempt_outcomes.entry(outcome.clone()).or_default()+=*count;}
        self.review_runs_without_verdict+=r.steps.iter().filter(|e|e.stage==Stage::Review&&e.verdict.is_none()).count();
        for step in &r.steps{*self.follow_up_outcomes.entry(outcome_key(step.status)).or_default()+=1;}
        if r.root_had_retry{self.root_retried+=1;}
        if r.root.status==Outcome::Completed{self.completed_process+=1;}
        // A user exclusion is authoritative. Otherwise an orchestrator
        // exclusion indicates changed requirements or unusable evidence.
        let excluded=r.user.as_ref().map(|f|f.verdict).or_else(||r.orchestrator.as_ref().map(|f|f.verdict))==Some(Verdict::NotComparable);
        if excluded{self.excluded_from_review_quality+=1;}
        else if let Some(first)=r.first_review(){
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
        self.changed_executor+=r.fixes().any(|e|e.model!=r.root.model) as usize;
        if !excluded {
            if let Some(ms)=r.accepted_after_ms(){self.accepted_time_samples+=1;self.accepted_time_total_ms=self.accepted_time_total_ms.saturating_add(ms);}
        }
        if let Some(f)=&r.orchestrator{
            if f.verdict==Verdict::NotComparable{self.orchestrator_not_comparable+=1;}
            else{self.orchestrator_rated+=1;self.orchestrator_accepted+=(f.verdict==Verdict::Accepted) as usize;}
            self.orchestrator_checks_passed+=matches!(f.checks,Some(Check::Passed)) as usize;
            self.orchestrator_checks_failed+=matches!(f.checks,Some(Check::Failed)) as usize;
        }
        if let Some(f)=&r.user{
            if f.verdict==Verdict::NotComparable{self.user_not_comparable+=1;}
            else{self.user_rated+=1;self.user_accepted+=(f.verdict==Verdict::Accepted) as usize;}
            self.user_checks_passed+=matches!(f.checks,Some(Check::Passed)) as usize;
            self.user_checks_failed+=matches!(f.checks,Some(Check::Failed)) as usize;
        }
        self.reported_checks_passed=self.orchestrator_checks_passed+self.user_checks_passed;
        self.reported_checks_failed=self.orchestrator_checks_failed+self.user_checks_failed;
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
        bound(&mut rows);
        Ok(Self{path,rows:Mutex::new(rows)})
    }
    pub(super) fn record(&self,event:Event,enabled:bool)->io::Result<bool>{
        if !enabled{return Ok(false);}
        let mut rows=self.rows.lock().map_err(|e|io::Error::other(e.to_string()))?;
        let mut next=rows.clone();
        let pos=next.iter().position(|r|r.root.project_id==event.project_id&&r.root.root_id==event.root_id);
        if event.stage==Stage::Root{
            if let Some(i)=pos{
                let r=&mut next[i];
                if r.root.started_at_ms>=event.started_at_ms{return Ok(false);}
                *r.earlier_root_outcomes.entry(outcome_key(r.root.status)).or_default()+=1;
                r.root_attempts=r.root_attempts.saturating_add(1);r.root_had_retry=true;
                r.root=event;
            }else{next.push(Root::new(event));}
        }else if let Some(i)=pos{
            let r=&mut next[i];
            if let Some(step)=r.steps.iter_mut().find(|e|e.step_id==event.step_id){
                if step.started_at_ms>=event.started_at_ms{return Ok(false);}
                *step=event;
            }else if r.steps.len()<MAX_STEPS{r.steps.push(event);}
            else{return Ok(false);}
        }else{return Ok(false);} // no retroactive or post-reset root recreation
        bound(&mut next);
        save(&self.path,&next)?;*rows=next;Ok(true)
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
        json!({"models":models,"by_category":by_category,"recent":recent,"retention_roots":MAX_ROOTS,"retention_events":MAX_EVENTS,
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
    let store=app.clone();
    tokio::task::spawn_blocking(move||store.delegation_quality.feedback(input,Source::User))
        .await.map_err(|e|(StatusCode::INTERNAL_SERVER_ERROR,e.to_string()))?
        .map_err(|e|(StatusCode::BAD_REQUEST,e.to_string()))?;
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

#[cfg(test)]
mod tests{
    use super::*;
    fn event(root:u64,step:u64,model:&str,stage:Stage,status:Outcome,verdict:Option<Verdict>,start:u64)->Event{
        Event{project_id:1,root_id:root,step_id:step,model:model.into(),stage,classification:Classification{category:Category::BugFix,complexity:Complexity::Moderate},
            status,verdict,context_tokens:Some(4096),started_at_ms:start,elapsed_ms:100}
    }
    #[test]
    fn only_valid_reviews_enter_quality_denominator_and_rework_belongs_to_root(){
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("quality.json");
        let store=Store::load(path.clone()).unwrap();
        let root=event(1,1,"model",Stage::Root,Outcome::Completed,None,100);
        assert!(store.record(root.clone(),true).unwrap());
        assert!(!store.record(root,true).unwrap());
        store.record(event(1,2,"reviewer",Stage::Review,Outcome::Completed,Some(Verdict::NeedsChanges),300),true).unwrap();
        store.record(event(1,3,"fixer",Stage::Fix,Outcome::Completed,None,500),true).unwrap();
        store.record(event(1,4,"reviewer",Stage::Review,Outcome::Completed,Some(Verdict::Accepted),700),true).unwrap();
        store.record(event(5,5,"model",Stage::Root,Outcome::OomReported,None,900),true).unwrap();
        store.record(event(6,6,"model",Stage::Root,Outcome::Completed,None,1000),true).unwrap();
        store.record(event(6,7,"reviewer",Stage::Review,Outcome::Failed,None,1200),true).unwrap();
        store.record(event(8,8,"model",Stage::Root,Outcome::Completed,None,1300),true).unwrap();
        store.record(event(8,9,"reviewer",Stage::Review,Outcome::Completed,Some(Verdict::Accepted),1500),true).unwrap();
        let summary=store.export(Some("model"),None,false);
        let s=&summary["models"]["model"];
        assert_eq!(s["tasks"],4);assert_eq!(s["reviewed"],2);
        assert_eq!(s["first_review_accepted"],1);assert_eq!(s["accepted_after_changes"],1);
        assert_eq!(s["technical_or_unconfirmed"],2);assert_eq!(s["root_outcomes"]["oom_reported"],1);
        assert_eq!(s["changed_executor"],1);assert_eq!(s["correction_steps"],1);
        assert_eq!(s["accepted_time_samples"],2);assert_eq!(s["accepted_time_total_ms"],1000);
        assert!(summary["models"].get("fixer").is_none());
        assert_eq!(Store::load(path).unwrap().export(Some("model"),None,false),summary);
    }
    #[test]
    fn retry_feedback_sources_provider_filter_and_reset_are_independent(){
        let dir=tempfile::tempdir().unwrap();let store=Store::load(dir.path().join("quality.json")).unwrap();
        let model="rustingstrata::model";
        store.record(event(1,1,model,Stage::Root,Outcome::ContextFull,None,100),true).unwrap();
        store.record(event(1,1,model,Stage::Root,Outcome::Completed,None,300),true).unwrap();
        store.record(event(1,2,"reviewer",Stage::Review,Outcome::Completed,Some(Verdict::Accepted),500),true).unwrap();
        let input=|verdict,checks,evidence|FeedbackInput{project_id:1,root_id:1,verdict,checks,check_evidence:evidence};
        assert!(store.feedback(input(Verdict::Accepted,Some(Check::Passed),None),Source::Orchestrator).is_err());
        store.feedback(input(Verdict::Accepted,Some(Check::Passed),Some("cargo test: exit 0".into())),Source::Orchestrator).unwrap();
        store.feedback(input(Verdict::NeedsChanges,None,None),Source::User).unwrap();
        assert!(!store.record(event(3,3,"ollama",Stage::Root,Outcome::Completed,None,700),false).unwrap());
        store.record(event(4,4,"ollama",Stage::Root,Outcome::Cancelled,None,800),true).unwrap();
        let export=store.export(None,Some(true),true);let s=&export["models"][model];
        assert_eq!(s["tasks"],1);assert_eq!(s["root_retried"],1);assert_eq!(s["root_attempt_outcomes"]["context_full"],1);
        assert_eq!(s["first_review_accepted"],1);assert_eq!(s["accepted_without_root_retry"],0);
        assert_eq!(s["orchestrator_accepted"],1);assert_eq!(s["user_accepted"],0);assert_eq!(s["user_rated"],1);
        assert_eq!(s["reported_checks_passed"],1);assert_eq!(export["recent"][0]["root_attempts"],2);
        assert!(export["models"].get("ollama").is_none());
        store.reset(Some(model)).unwrap();
        assert!(!store.record(event(1,5,"reviewer",Stage::Review,Outcome::Completed,Some(Verdict::Accepted),900),true).unwrap());
        assert!(store.export(Some(model),None,false)["models"].as_object().unwrap().is_empty());
        assert_eq!(store.export(None,Some(false),false)["models"]["ollama"]["tasks"],1);
    }
    #[test]
    fn malformed_or_technical_review_does_not_convert_process_exit_into_quality(){
        let dir=tempfile::tempdir().unwrap();let store=Store::load(dir.path().join("quality.json")).unwrap();
        assert!(!store.record(event(1,2,"reviewer",Stage::Review,Outcome::Completed,Some(Verdict::Accepted),300),true).unwrap());
        store.record(event(1,1,"model",Stage::Root,Outcome::Cancelled,None,100),true).unwrap();
        let feedback=FeedbackInput{project_id:1,root_id:1,verdict:Verdict::Accepted,checks:None,check_evidence:None};
        assert!(store.feedback(feedback,Source::User).is_err());
        assert_eq!(store.export(None,None,false)["models"]["model"]["reviewed"],0);
    }
    #[test]
    fn changed_requirements_exclude_review_not_process_counts_and_user_has_priority(){
        let dir=tempfile::tempdir().unwrap();let store=Store::load(dir.path().join("quality.json")).unwrap();
        store.record(event(1,1,"model",Stage::Root,Outcome::Completed,None,100),true).unwrap();
        store.record(event(1,2,"reviewer",Stage::Review,Outcome::Completed,Some(Verdict::NeedsChanges),200),true).unwrap();
        let rating=|verdict|FeedbackInput{project_id:1,root_id:1,verdict,checks:None,check_evidence:None};
        store.feedback(rating(Verdict::NotComparable),Source::Orchestrator).unwrap();
        let value=store.export(None,None,false);let s=&value["models"]["model"];
        assert_eq!(s["tasks"],1);assert_eq!(s["reviewed"],0);assert_eq!(s["excluded_from_review_quality"],1);
        assert_eq!(s["orchestrator_rated"],0);assert_eq!(s["orchestrator_not_comparable"],1);
        store.feedback(rating(Verdict::NeedsChanges),Source::User).unwrap();
        let value=store.export(None,None,false);let s=&value["models"]["model"];
        assert_eq!(s["reviewed"],1);assert_eq!(s["first_review_needs_changes"],1);
        assert_eq!(s["user_rated"],1);assert_eq!(s["user_accepted"],0);
    }
}
