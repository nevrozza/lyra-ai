//! Wire types for the isolated provider diagnostics. Project tool dispatch
//! belongs to the protected Client Pi runtime, not a second agent loop.
use std::io;
use serde_json::{Value,json};
use super::api_catalog::Protocol;

pub(super) const MAX_CALLS:usize=8;
pub(super) const MAX_ARGUMENTS:usize=48*1024;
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
