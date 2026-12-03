//! Protocol-neutral execution loop. A toolset is a local capability, not a
//! provider-supplied list of commands. Chat receives an empty toolset until
//! a separately authorized workspace adapter is available.
use std::{collections::BTreeSet,io,sync::atomic::{AtomicBool,Ordering}};
use serde_json::{Value,json};
use lyra_protocol::work_activity::{ToolActivity,ToolPhase,push_recent};
use super::{api_catalog::{Profile,Protocol},api_stream::{self,Output,Options,MAX_OUTPUT,MAX_ITEMS}};

pub(super) const MAX_CALLS:usize=8;
pub(super) const MAX_ARGUMENTS:usize=48*1024;
const MAX_ROUNDS:usize=24;
const MAX_TOTAL_CALLS:usize=96;
const MAX_RESULT:usize=48*1024;
const MAX_INPUT:usize=2*1024*1024;
fn invalid(s:&str)->io::Error{io::Error::other(s)}
#[derive(Clone)]
pub(super) struct Tool{pub name:&'static str,pub description:&'static str,pub parameters:Value}
impl Tool{
    pub(super) fn schema(&self,protocol:Protocol)->Value{
        let function=json!({"name":self.name,"description":self.description,"parameters":self.parameters});
        match protocol{
            Protocol::Compatible=>json!({"type":"function","function":function}),
            Protocol::Openai=>{
                let mut schema=function;schema["type"]=json!("function");schema["strict"]=json!(false);schema
            }
        }
    }
}
#[derive(Clone)]
pub(super) struct Call{pub id:String,pub name:String,pub arguments:String}
impl Call{
    pub(super) fn from_fields(id:&str,name:&str,arguments:&str)->io::Result<Self>{
        if id.is_empty()||id.len()>256||id.chars().any(|c|c.is_control()||c.is_whitespace())||
            name.is_empty()||name.len()>64||!name.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'_'||b==b'-')||arguments.len()>MAX_ARGUMENTS{
            return Err(invalid("Invalid tool call identity or argument size"))
        }
        Ok(Self{id:id.into(),name:name.into(),arguments:arguments.into()})
    }
}
pub(super) trait Toolset{
    fn check(&self)->io::Result<()>{Ok(())}
    fn finish(&mut self)->io::Result<()>{self.check()}
    fn definitions(&self)->Vec<Tool>;
    fn validate_round(&self,_:&[Call])->io::Result<()>{Ok(())}
    // Validation MUST be free of side effects. All calls in a round are
    // validated before the first one can execute.
    fn validate(&self,name:&str,args:&Value)->io::Result<()>;
    fn execute(&mut self,name:&str,args:Value)->io::Result<Value>;
}
pub(super) struct NoTools;
impl Toolset for NoTools{
    fn definitions(&self)->Vec<Tool>{Vec::new()}
    fn validate(&self,_:&str,_:&Value)->io::Result<()>{Err(invalid("Tools not authorized"))}
    fn execute(&mut self,_:&str,_:Value)->io::Result<Value>{Err(invalid("Tools not authorized"))}
}
fn check_stop(stop:&AtomicBool)->io::Result<()>{
    if stop.load(Ordering::Acquire){Err(invalid("Generation stopped locally"))}else{Ok(())}
}
fn append(target:&mut String,value:&str)->io::Result<()>{
    if target.len()+value.len()>MAX_OUTPUT{return Err(invalid("API output limit reached"))}
    target.push_str(value);Ok(())
}
fn result_item(protocol:Protocol,id:&str,result:&str)->Value{
    match protocol{
        Protocol::Compatible=>json!({"role":"tool","tool_call_id":id,"content":result}),
        Protocol::Openai=>json!({"type":"function_call_output","call_id":id,"output":result}),
    }
}
fn check_history(input:&[Value],items:&[Value])->io::Result<()>{
    if serde_json::to_vec(input)?.len()>MAX_INPUT||serde_json::to_vec(items)?.len()>MAX_ITEMS{
        return Err(invalid("Tool conversation history limit reached"))
    }
    Ok(())
}
fn total_usage(prior:Option<&Value>,current:Option<&Value>)->Option<Value>{
    let (a,b)=(prior?,current?);
    let mut total=serde_json::Map::new();
    for key in ["prompt_tokens","completion_tokens","total_tokens","reasoning_tokens"]{
        if let (Some(x),Some(y))=(a[key].as_u64(),b[key].as_u64()){
            total.insert(key.into(),json!(x.saturating_add(y)));
        }
    }
    (!total.is_empty()).then_some(Value::Object(total))
}
pub(super) fn run(
    protocol:Protocol,history:&[Value],tools:&mut impl Toolset,stop:&AtomicBool,
    mut round:impl FnMut(&[Value],&[Tool],&mut dyn FnMut(&Output))->io::Result<Output>,
    mut publish:impl FnMut(&Output),
)->io::Result<Output>{
    let definitions=tools.definitions();
    let names=definitions.iter().map(|t|t.name).collect::<BTreeSet<_>>();
    if names.len()!=definitions.len()||definitions.len()>32{return Err(invalid("Invalid tool capability catalog"))}
    let mut input=history.to_vec();
    let mut result=Output::default();
    let mut seen=BTreeSet::new();
    for i in 0..MAX_ROUNDS{
        check_stop(stop)?;
        tools.check()?;
        check_history(&input,&result.items)?;
        let current=round(&input,&definitions,&mut |part|{
            // Publish only bounded text and summary; never partial arguments,
            // opaque items or provider-controlled executable content.
            let mut view=result.clone();
            if append(&mut view.text,&part.text).is_ok()&&append(&mut view.reasoning,&part.reasoning).is_ok(){publish(&view);}
        })?;
        check_stop(stop)?;
        tools.check()?;
        append(&mut result.text,&current.text)?;
        append(&mut result.reasoning,&current.reasoning)?;
        result.usage=if i==0{current.usage.clone()}else{total_usage(result.usage.as_ref(),current.usage.as_ref())};
        result.finish_reason=current.finish_reason.clone();
        let calling=current.finish_reason.as_deref()==Some("tool_calls");
        if !calling&&!current.calls.is_empty(){return Err(invalid("Unconfirmed tool calls"))}
        result.items.extend(current.items.iter().cloned());
        if !calling{
            check_history(&input,&result.items)?;
            tools.finish()?;
            publish(&result);
            return Ok(result)
        }
        if i+1==MAX_ROUNDS||current.calls.is_empty()||current.calls.len()>MAX_CALLS||seen.len()+current.calls.len()>MAX_TOTAL_CALLS{
            return Err(invalid("Tool call or round limit reached"))
        }
        // Validate the entire round before any side effect. Never rerun an
        // earlier call even when the provider repeats an ID in a later round.
        tools.validate_round(&current.calls)?;
        let mut validated=Vec::new();
        for call in &current.calls{
            if !names.contains(call.name.as_str())||!seen.insert(call.id.clone()){
                return Err(invalid("Unknown or repeated tool call"))
            }
            let args:Value=serde_json::from_str(&call.arguments).map_err(|_|invalid("Invalid tool argument JSON"))?;
            if !args.is_object(){return Err(invalid("Tool arguments must be a JSON object"))}
            tools.validate(&call.name,&args)?;
            validated.push((call,args));
        }
        input.extend(current.items);
        check_history(&input,&result.items)?;
        for (call,args) in validated{
            check_stop(stop)?;
            // Errors are not automatically retried. The tool adapter must
            // distinguish a normal tool-level rejection from uncertain effects.
            tools.check()?;
            // Only an already validated local tool can appear as executing.
            if let Some(activity)=ToolActivity::new(&call.name,ToolPhase::Executing){
                push_recent(&mut result.tool_activity,activity);
                publish(&result);
            }
            let value=tools.execute(&call.name,args)?;
            if let Some(last)=result.tool_activity.last_mut().filter(|last|last.phase()==ToolPhase::Executing){
                last.mark_returned();
                publish(&result);
            }
            check_stop(stop)?;
            tools.check()?;
            let serialized=serde_json::to_string(&value)?;
            if serialized.len()>MAX_RESULT{return Err(invalid("Tool result limit reached"))}
            let item=result_item(protocol,&call.id,&serialized);
            input.push(item.clone());result.items.push(item);
            check_history(&input,&result.items)?;
        }
        publish(&result);
    }
    Err(invalid("Tool round limit reached"))
}
pub(super) fn generate(p:&Profile,model:&str,messages:&[Value],options:Options,stop:&AtomicBool,tools:&mut impl Toolset,publish:impl FnMut(&Output))->io::Result<Output>{
    run(p.protocol,messages,tools,stop,|input,defs,emit|api_stream::generate_round(p,model,input,options,defs,stop,emit),publish)
}

#[cfg(test)]
mod tests{
    use super::*;
    #[derive(Default)]
    struct Fake{calls:Vec<Value>}
    impl Toolset for Fake{
        fn definitions(&self)->Vec<Tool>{vec![Tool{name:"lookup",description:"Read a test value",parameters:json!({"type":"object","properties":{"key":{"type":"string"}},"required":["key"],"additionalProperties":false})}]}
        fn validate(&self,name:&str,args:&Value)->io::Result<()>{
            if name!="lookup"||args.as_object().is_none_or(|a|a.len()!=1)||args["key"].as_str().is_none(){return Err(invalid("Invalid lookup arguments"))}
            Ok(())
        }
        fn execute(&mut self,_:&str,args:Value)->io::Result<Value>{self.calls.push(args);Ok(json!({"value":"found"}))}
    }
    fn calling(protocol:Protocol,id:&str,args:&str)->Output{
        let mut o=Output::default();
        o.finish_reason=Some("tool_calls".into());
        o.calls=vec![Call::from_fields(id,"lookup",args).unwrap()];
        o.items=match protocol{
            Protocol::Compatible=>vec![json!({"role":"assistant","tool_calls":[{"id":id,"type":"function","function":{"name":"lookup","arguments":args}}]})],
            Protocol::Openai=>vec![json!({"type":"reasoning","encrypted_content":"opaque"}),json!({"type":"function_call","call_id":id,"name":"lookup","arguments":args})],
        };
        o
    }
    #[test]fn hub_api_tool_loop_continues_with_matching_protocol_and_receipt(){
        for protocol in [Protocol::Compatible,Protocol::Openai]{
            let mut tools=Fake::default();let mut rounds=0;
            let out=run(protocol,&[json!({"role":"user","content":"read"})],&mut tools,&AtomicBool::new(false),|input,defs,_|{
                let schema=defs[0].schema(protocol);
                if protocol==Protocol::Openai{assert_eq!(schema["name"],"lookup")}else{assert_eq!(schema["function"]["name"],"lookup")}
                rounds+=1;
                if rounds==1{Ok(calling(protocol,"call_1",r#"{"key":"a"}"#))}
                else{
                    let last=input.last().unwrap();
                    if protocol==Protocol::Openai{assert_eq!(input[1]["encrypted_content"],"opaque");assert_eq!(last["call_id"],"call_1");assert_eq!(last["type"],"function_call_output");}
                    else{assert_eq!(last["tool_call_id"],"call_1");assert_eq!(last["role"],"tool");}
                    let mut done=Output::default();done.text="done".into();done.finish_reason=Some("stop".into());Ok(done)
                }
            },|_|{}).unwrap();
            assert_eq!(rounds,2);assert_eq!(tools.calls,vec![json!({"key":"a"})]);assert_eq!(out.text,"done");
        }
    }
    #[test]fn tool_activity_reports_validated_execution_and_return_without_arguments(){
        let mut tools=Fake::default();let mut rounds=0;let mut activity=Vec::new();
        let out=run(Protocol::Compatible,&[],&mut tools,&AtomicBool::new(false),|_,_,_|{
            rounds+=1;
            if rounds==1{Ok(calling(Protocol::Compatible,"call_1",r#"{"key":"private"}"#))}
            else{let mut done=Output::default();done.text="done".into();done.finish_reason=Some("stop".into());Ok(done)}
        },|part|activity.push(serde_json::to_value(&part.tool_activity).unwrap())).unwrap();
        assert!(activity.contains(&json!([{"name":"lookup","phase":"executing"}])));
        assert!(activity.contains(&json!([{"name":"lookup","phase":"returned"}])));
        assert!(!serde_json::to_string(&activity).unwrap().contains("private"));
        assert!(serde_json::to_value(out).unwrap().get("tool_activity").is_none());
    }
    #[test]fn hub_api_tool_loop_validates_all_calls_and_never_replays(){
        let mut tools=Fake::default();
        let result=run(Protocol::Compatible,&[],&mut tools,&AtomicBool::new(false),|_,_,_|{
            let mut out=calling(Protocol::Compatible,"call_1",r#"{"key":"a"}"#);
            out.calls.push(Call::from_fields("call_2","lookup","{}").unwrap());Ok(out)
        },|_|{});
        assert!(result.is_err());assert!(tools.calls.is_empty());
        let result=run(Protocol::Compatible,&[],&mut tools,&AtomicBool::new(false),|_,_,_|Ok(calling(Protocol::Compatible,"call_1",r#"{"key":"a"}"#)),|_|{});
        assert!(result.is_err());assert_eq!(tools.calls.len(),1);
    }
}
