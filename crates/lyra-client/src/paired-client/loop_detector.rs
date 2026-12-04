//! Bounded observation windows, not execution budgets. Only exact repeated
//! evidence triggers the detector; unique work can continue indefinitely.
use serde_json::Value;
use sha2::{Digest,Sha256};
use std::collections::VecDeque;
const WARN:usize=5;
const STOP:usize=8;
const MAX_PERIOD:usize=8;
const WINDOW:usize=STOP*MAX_PERIOD;
pub(super) const NOTICE:&str="Lyra detected five repetitions of the same pattern without new evidence. Stop repeating it: inspect the previous results, change the approach or report a concrete blocker. Three further repetitions may stop this message.";
#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub(super) enum Signal{None,Warn,Stop}
#[derive(Clone,Copy,Debug,PartialEq,Eq,PartialOrd,Ord)]
struct Observation{hash:[u8;32],mutation:bool,read:bool}
#[derive(Default)]
pub(super) struct Tools{history:VecDeque<Observation>,warning:Option<Vec<Observation>>}
impl Tools{
    pub(super) fn warned(&self)->bool{self.warning.is_some()}
    pub(super) fn observe(&mut self,name:&str,args:&Value,result:&Value)->Signal{
        // Never classify external side effects or approval/check responses
        // using superficial equality. They break a verified local pattern.
        if !matches!(name,"read"|"ls"|"prepare_write"|"write"|"edit"|"mkdir"|"delete"|"load_skill"|"list_mcp_tools"){
            self.history.clear();self.warning=None;return Signal::None
        }
        let mut args=args.clone();
        if let Some(fields)=args.as_object_mut(){fields.remove("tool_call_id");fields.remove("tool");}
        let mut hash=Sha256::new();
        hash.update(name.as_bytes());hash.update([0]);hash.update(args.to_string().as_bytes());
        hash.update([0]);hash.update(result.to_string().as_bytes());
        let observation=Observation{hash:hash.finalize().into(),
            mutation:matches!(name,"write"|"edit"|"mkdir"|"delete")&&result["ok"]==true,
            read:name=="read"&&result["ok"]==true};
        // Reset the warning on divergence from its predicted next event.
        if let Some(pattern)=&mut self.warning{
            if pattern.first()==Some(&observation){pattern.rotate_left(1);}
            else{self.warning=None;}
        }
        if self.history.len()==WINDOW{self.history.pop_front();}
        self.history.push_back(observation);
        let history=self.history.make_contiguous();
        for period in 1..=MAX_PERIOD.min(history.len()/WARN){
            let end=history.len();let pattern=&history[end-period..];
            // Repeated successful mutation responses alone do not establish
            // identical file state. Require a repeated read observation too.
            if pattern.iter().any(|o|o.mutation)&&!pattern.iter().any(|o|o.read){continue}
            let repeats=history.rchunks_exact(period).take_while(|chunk|*chunk==pattern).count();
            if repeats<WARN{continue}
            if self.warning.as_deref()==Some(pattern){
                if repeats>=STOP{return Signal::Stop}
            }else if self.warning.is_none(){
                self.warning=Some(pattern.to_vec());return Signal::Warn
            }
            return Signal::None
        }
        Signal::None
    }
}
// Exact repeated natural-language byte patterns; inspect only a bounded suffix.
// Avoid treating short whitespace, punctuation and ordinary code formatting
// as evidence. A warning records the exact expected continuation.
const MIN_TEXT_PERIOD:usize=64;
const MAX_TEXT_PERIOD:usize=1024;
#[derive(Default)]
pub(super) struct Text{tail:Vec<u8>,checked:usize,warning:Option<(Vec<u8>,usize)>}
impl Text{
    pub(super) fn warned(&self)->bool{self.warning.is_some()}
    pub(super) fn observe(&mut self,delta:&str)->Signal{
        let bytes=delta.as_bytes();
        if let Some((pattern,matched))=&mut self.warning{
            if bytes.iter().enumerate().all(|(i,b)|*b==pattern[(*matched+i)%pattern.len()]){
                *matched=matched.saturating_add(bytes.len());
                if *matched>=3*pattern.len(){return Signal::Stop}
            }else{self.warning=None;}
        }
        self.tail.extend_from_slice(bytes);
        if self.tail.len()>WARN*MAX_TEXT_PERIOD{self.tail.drain(..self.tail.len()-WARN*MAX_TEXT_PERIOD);}
        self.checked=self.checked.saturating_add(bytes.len());
        if self.warning.is_some()||self.checked<128{return Signal::None}
        self.checked=0;
        let end=self.tail.len();
        for period in MIN_TEXT_PERIOD..=MAX_TEXT_PERIOD.min(end/WARN){
            let pattern=&self.tail[end-period..];
            if (1..WARN).any(|i|self.tail[end-(i+1)*period..end-i*period]!=*pattern){continue}
            let Ok(s)=std::str::from_utf8(pattern) else{continue};
            if s.chars().filter(|c|c.is_alphabetic()).count()<24||s.split_whitespace().count()<8{continue}
            self.warning=Some((pattern.to_vec(),0));return Signal::Warn
        }
        Signal::None
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    use serde_json::json;
    #[test]fn repeated_read_warns_at_five_and_stops_at_eight(){
        let mut d=Tools::default();
        for i in 1..=8{
            assert_eq!(d.observe("read",&json!({"path":"a","tool_call_id":i.to_string()}),&json!({"ok":true,"text":"same"})),
                match i{5=>Signal::Warn,8=>Signal::Stop,_=>Signal::None});
        }
    }
    #[test]fn two_action_cycle_and_progress_reset(){
        let mut d=Tools::default();
        for i in 1..=8{
            assert_eq!(d.observe("read",&json!({"path":"a"}),&json!({"ok":true,"text":"same"})),Signal::None);
            assert_eq!(d.observe("edit",&json!({"path":"a","edits":[]}),&json!({"ok":false,"error":"EDIT_NOT_FOUND"})),
                match i{5=>Signal::Warn,8=>Signal::Stop,_=>Signal::None});
        }
        let mut d=Tools::default();
        for i in 0..1000{assert_eq!(d.observe("read",&json!({"path":"a"}),&json!({"ok":true,"text":i})),Signal::None);}
        for i in 1..=5{assert_eq!(d.observe("read",&json!({"path":"b"}),&json!({"ok":true,"text":"b"})),if i==5{Signal::Warn}else{Signal::None});}
        assert_eq!(d.observe("read",&json!({"path":"c"}),&json!({"ok":true,"text":"new"})),Signal::None);
        for _ in 0..3{assert_eq!(d.observe("read",&json!({"path":"b"}),&json!({"ok":true,"text":"b"})),Signal::None);}
    }
    #[test]fn observed_file_oscillation_warns_then_stops(){
        let mut d=Tools::default();
        for i in 1..=8{
            assert_eq!(d.observe("read",&json!({"path":"a"}),&json!({"ok":true,"text":"A"})),Signal::None);
            assert_eq!(d.observe("edit",&json!({"path":"a","from":"A","to":"B"}),&json!({"ok":true})),Signal::None);
            assert_eq!(d.observe("read",&json!({"path":"a"}),&json!({"ok":true,"text":"B"})),Signal::None);
            assert_eq!(d.observe("edit",&json!({"path":"a","from":"B","to":"A"}),&json!({"ok":true})),match i{5=>Signal::Warn,8=>Signal::Stop,_=>Signal::None});
        }
    }
    #[test]fn external_operations_break_local_pattern(){
        let mut d=Tools::default();
        for _ in 0..5{d.observe("read",&json!({"path":"a"}),&json!({"ok":true,"text":"a"}));}
        assert!(d.warned());
        assert_eq!(d.observe("call_mcp_tool",&json!({}),&json!({"ok":true})),Signal::None);
        assert!(!d.warned());
        for _ in 0..3{assert_eq!(d.observe("read",&json!({"path":"a"}),&json!({"ok":true,"text":"a"})),Signal::None);}
    }
    #[test]fn repeated_successful_writes_without_reads_are_not_proof(){
        let mut d=Tools::default();
        for _ in 0..20{assert_eq!(d.observe("write",&json!({"path":"a","content":"x"}),&json!({"ok":true})),Signal::None);}
    }
    #[test]fn text_repetition_and_divergence(){
        let phrase="We must inspect the current file before deciding how to change the implementation. ";
        let mut d=Text::default();
        assert_eq!(d.observe(&phrase.repeat(5)),Signal::Warn);
        assert_eq!(d.observe(phrase),Signal::None);
        assert_eq!(d.observe(&phrase.repeat(2)),Signal::Stop);
        let mut d=Text::default();
        assert_eq!(d.observe(&phrase.repeat(5)),Signal::Warn);
        assert_eq!(d.observe("A different approach now."),Signal::None);
        assert!(!d.warned());
        let mut d=Text::default();
        assert_eq!(d.observe(&" ".repeat(10000)),Signal::None);
    }
}
