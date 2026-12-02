//! Parse a bounded, side-effect-free subset of JavaScript. No host execution.
use serde_json::{Value,json};
struct Parser<'a>{rest:&'a str,nodes:usize}
impl<'a> Parser<'a>{
    fn eat(&mut self,s:&str)->bool{
        self.rest=self.rest.trim_start();
        if let Some(rest)=self.rest.strip_prefix(s){self.rest=rest;true}else{false}
    }
    fn word(&mut self,s:&str)->bool{
        self.rest=self.rest.trim_start();
        let Some(rest)=self.rest.strip_prefix(s)else{return false};
        if rest.starts_with(|c:char|c.is_ascii_alphanumeric()||c=='_'||c=='$'){return false;}
        self.rest=rest;true
    }
    fn require(&mut self,s:&str)->Option<()>{self.eat(s).then_some(())}
    fn expr(&mut self,min:u8,depth:u8)->Option<Value>{
        self.nodes+=1;if depth>24||self.nodes>128{return None;}
        let mut left=if self.eat("("){let a=self.expr(0,depth+1)?;self.require(")")?;a}
        else if self.rest.trim_start().starts_with("Math.min")||self.rest.trim_start().starts_with("Math.max"){
            let op=if self.eat("Math.min"){"min"}else{self.require("Math.max")?;"max"};
            self.require("(")?;let a=self.expr(0,depth+1)?;self.require(",")?;
            let b=self.expr(0,depth+1)?;self.require(")")?;json!([op,a,b])
        }else if self.word("x"){json!("x")}else if self.word("y"){json!("y")}else{
            let sign=self.eat("-");self.rest=self.rest.trim_start();
            let n=self.rest.bytes().take_while(|b|b.is_ascii_digit()).count();
            if n==0{return None;}
            let digits=&self.rest[..n];if n>1&&digits.starts_with('0'){return None;}
            let v=digits.parse::<i64>().ok()?;self.rest=&self.rest[n..];
            // Stay in JS safe integer range.
            if v>9_007_199_254_740_991{return None;}json!(if sign{v.checked_neg()?}else{v})
        };
        loop{
            if min==0&&self.eat("?"){
                let yes=self.expr(0,depth+1)?;self.require(":")?;let no=self.expr(0,depth+1)?;
                left=json!(["if",left,yes,no]);continue;
            }
            let mut found=None;
            for (token,op,prec) in [("<=","le",1),(">=","ge",1),("<","lt",1),(">","gt",1),("+","add",2),("-","sub",2),("*","mul",3)]{
                if prec>=min&&self.eat(token){found=Some((op,prec));break;}
            }
            let Some((op,prec))=found else{break};
            let right=self.expr(prec+1,depth+1)?;
            left=match op{"ge"=>json!(["le",right,left]),"gt"=>json!(["lt",right,left]),_=>json!([op,left,right])};
        }
        Some(left)
    }
}
pub(super) fn parse(source:&str)->Option<Value>{
    if source.len()>8192{return None;}
    let mut p=Parser{rest:source,nodes:0};
    if !p.word("function")||!p.word("solve"){return None;}
    p.require("(")?;if !p.word("x"){return None;}p.require(",")?;if !p.word("y"){return None;}
    p.require(")")?;p.require("{")?;if !p.word("return"){return None;}
    let e=p.expr(0,0)?;p.eat(";");p.require("}")?;
    p.rest.trim().is_empty().then_some(e)
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn supported_js_and_rejected_host_code(){
        assert_eq!(parse("function solve(x,y){return Math.min(8,Math.max(0,x+y));}"),Some(json!(["min",8,["max",0,["add","x","y"]]])));
        assert_eq!(parse("function solve(x,y){return x<y?x+3:y+3;}"),Some(json!(["if",["lt","x","y"],["add","x",3],["add","y",3]])));
        assert!(parse("function solve(x,y){return require('fs');}").is_none());
        assert!(parse("function solve(x,y){return 1;} extra()").is_none());
    }
}
