//! Deterministic agent fixtures. Model-produced expressions are data, never
//! executable host code. No network, shell or user projects are required.
use serde_json::{Value,json};
use std::io::{self,BufRead,Write};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) enum Scenario { Files, Implement, Fix, Refactor, Mcp }
pub(crate) const SCENARIOS: [Scenario;5]=[Scenario::Files,Scenario::Implement,Scenario::Fix,Scenario::Refactor,Scenario::Mcp];
pub(crate) const REPEATS: usize=2;

impl Scenario {
    pub(crate) fn id(self)-> &'static str {
        match self { Self::Files=>"file_filter",Self::Implement=>"implement",Self::Fix=>"bug_fix",Self::Refactor=>"refactor",Self::Mcp=>"mcp_filter" }
    }
    pub(crate) fn is_mcp(self)->bool { self==Self::Mcp }
}
pub(crate) struct Fixture { pub prompt:String,pub files:Vec<(String,String)>,scenario:Scenario,seed:u64 }
const LANG:&str="Return only a JSON expression tree, no Markdown. Leaves are integers or variables \"x\", \"y\". Binary operators: [\"add\",a,b], sub, mul, min, max, lt, le. Comparisons return 1 or 0. Conditional: [\"if\",condition,yes,no]. No other operations.";

impl Fixture {
    pub(crate) fn new(scenario:Scenario,seed:u64)->Self {
        let cap=3+(seed%13) as i64;
        let (prompt,files)=match scenario {
            Scenario::Files=>("Read part-1.txt through part-4.txt. Find the single TARGET= value in each. Return only a JSON array of four strings in file order.".into(),
                (1..=4).map(|i|(format!("part-{i}.txt"),page(seed,i))).collect()),
            Scenario::Mcp=>("Call the benchmark MCP get_page tool for pages 1 through 4. Find the single TARGET= value in each response. Return only a JSON array of four strings in page order.".into(),vec![]),
            Scenario::Implement=>(format!("Read contract.txt and implement the function. {LANG}"),vec![("contract.txt".into(),format!("Return x+y clamped to the inclusive interval [0,{cap}]. Handle negative values."))]),
            Scenario::Fix=>(format!("Read contract.txt and broken.json. Correct the bug. {LANG}"),vec![("contract.txt".into(),format!("Return x-y clamped to the inclusive interval [0,{cap}].")),("broken.json".into(),json!(["min",cap,["min",0,["sub","x","y"]]]).to_string())]),
            Scenario::Refactor=>(format!("Read original.json and contract.txt. Refactor without changing behavior. No if, lt or le; at most five expression nodes (each operator, literal or variable is a node). {LANG}"),vec![("contract.txt".into(),"Preserve original.json behavior, including equality.".into()),("original.json".into(),json!(["if",["lt","x","y"],["add","x",cap],["add","y",cap]]).to_string())]),
        };
        Self{prompt,files,scenario,seed}
    }
    pub(crate) fn total(&self)->u32 { if matches!(self.scenario,Scenario::Files|Scenario::Mcp){4}else{50} }
    pub(crate) fn verify(&self,answer:&str)->u32 {
        if answer.len()>8192{return 0;}
        let Ok(v)=serde_json::from_str::<Value>(answer.trim()) else{return 0;};
        if matches!(self.scenario,Scenario::Files|Scenario::Mcp){
            let Some(items)=v.as_array().filter(|a|a.len()==4) else{return 0;};
            return items.iter().enumerate().filter(|(i,v)| v.as_str()==Some(target(self.seed,*i as u32+1).as_str())).count() as u32;
        }
        if !valid(&v,0) || (self.scenario==Scenario::Refactor && !size(&v,0).is_some_and(|n|n<=5)){return 0;}
        let cap=3+(self.seed%13) as i64;
        let values=[-100,-1,0,1,cap,cap+1,100];
        let check=|x:i64,y:i64| eval(&v,x,y,0)==Some(match self.scenario {
            Scenario::Implement=>(x+y).clamp(0,cap),Scenario::Fix=>(x-y).clamp(0,cap),Scenario::Refactor=>x.min(y)+cap,_=>unreachable!()});
        let mut passed=0;
        for x in values { for y in values { if check(x,y){passed+=1;} } }
        if check((self.seed%97) as i64-48,((self.seed/97)%97) as i64-48){passed+=1;}
        passed
    }
}
// Validate even unselected branches; evaluation itself short-circuits.
fn valid(v:&Value,d:u8)->bool {
    if d>24{return false;}
    if v.is_i64()||matches!(v.as_str(),Some("x"|"y")){return true;}
    let Some(a)=v.as_array() else{return false;};
    let Some(op)=a.first().and_then(Value::as_str) else{return false;};
    let arity=match op{"if"=>4,"add"|"sub"|"mul"|"min"|"max"|"lt"|"le"=>3,_=>return false};
    a.len()==arity && a[1..].iter().all(|v|valid(v,d+1))
}
fn eval(v:&Value,x:i64,y:i64,d:u8)->Option<i64>{
    if d>24{return None;}
    if let Some(n)=v.as_i64(){return Some(n);}
    if let Some(n)=v.as_str(){return match n{"x"=>Some(x),"y"=>Some(y),_=>None};}
    let a=v.as_array()?;let op=a.first()?.as_str()?;
    let l=eval(a.get(1)?,x,y,d+1)?;
    if op=="if" && a.len()==4 {return eval(&a[if l!=0{2}else{3}],x,y,d+1);}
    if a.len()!=3{return None;}
    let r=eval(&a[2],x,y,d+1)?;
    match op{"add"=>l.checked_add(r),"sub"=>l.checked_sub(r),"mul"=>l.checked_mul(r),"min"=>Some(l.min(r)),"max"=>Some(l.max(r)),"lt"=>Some(i64::from(l<r)),"le"=>Some(i64::from(l<=r)),_=>None}
}
fn size(v:&Value,d:u8)->Option<usize>{
    if d>5{return None;}
    if v.is_i64()||matches!(v.as_str(),Some("x"|"y")){return Some(1);}
    let a=v.as_array()?;
    if a.len()!=3||!matches!(a.first()?.as_str()?,"add"|"sub"|"mul"|"min"|"max"){return None;}
    Some(1+size(&a[1],d+1)?+size(&a[2],d+1)?)
}
fn target(seed:u64,i:u32)->String{format!("{:08x}",(seed as u32).rotate_left(i*5)^(i*7919))}
fn page(seed:u64,i:u32)->String{
    let mut out=String::new();
    for n in 1..=36 {
        if n==i*7 {out.push_str(&format!("TARGET={}\n",target(seed,i)));}
        else{out.push_str(&format!("record={i:02}-{n:03} status=normal checksum={:08x}\n",(n*31337)^(i*137)));}
    }
    out
}
// Minimal trusted, read-only stdio MCP fixture. No filesystem or network.
pub(crate) fn serve_mcp(seed:u64)->io::Result<()>{
    let mut out=io::stdout().lock();
    for line in io::stdin().lock().lines(){
        if let Ok(req)=serde_json::from_str::<Value>(&line?){
            if let Some(resp)=response(seed,&req){writeln!(out,"{resp}")?;out.flush()?;}
        }
    }
    Ok(())
}
fn response(seed:u64,req:&Value)->Option<Value>{
    let id=req.get("id")?.clone();
    let result=match req["method"].as_str()? {
        "initialize"=>json!({"protocolVersion":req["params"]["protocolVersion"].as_str().unwrap_or("2024-11-05"),"capabilities":{"tools":{"listChanged":false}},"serverInfo":{"name":"lyra-benchmark","version":"1"}}),
        "ping"=>json!({}),
        "tools/list"=>json!({"tools":[{"name":"get_page","description":"Read a synthetic records page (1 to 4).","inputSchema":{"type":"object","properties":{"page":{"type":"integer","minimum":1,"maximum":4}},"required":["page"],"additionalProperties":false},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}]}),
        "tools/call"=>match req["params"]["arguments"]["page"].as_u64().filter(|n|(1..=4).contains(n)&&req["params"]["name"]=="get_page"){
            Some(n)=>json!({"content":[{"type":"text","text":page(seed,n as u32)}],"isError":false}),
            None=>json!({"content":[{"type":"text","text":"Invalid page or tool"}],"isError":true}),
        },
        "resources/list"=>json!({"resources":[]}),"resources/templates/list"=>json!({"resourceTemplates":[]}),"prompts/list"=>json!({"prompts":[]}),
        _=>return Some(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn behavioral_checks_and_refactor_constraint(){
        let seed=5;let cap=8;
        let imp=Fixture::new(Scenario::Implement,seed);
        assert_eq!(imp.verify(&json!(["min",cap,["max",0,["add","x","y"]]]).to_string()),50);
        assert!(imp.verify("[\"add\",\"x\",\"y\"]")<50);
        let fix=Fixture::new(Scenario::Fix,seed);
        assert!(fix.verify(&fix.files[1].1)<50);
        assert_eq!(fix.verify(&json!(["min",cap,["max",0,["sub","x","y"]]]).to_string()),50);
        let refactor=Fixture::new(Scenario::Refactor,seed);
        assert_eq!(refactor.verify(&refactor.files[1].1),0);
        assert_eq!(refactor.verify(&json!(["add",["min","x","y"],cap]).to_string()),50);
        assert_eq!(imp.verify("[\"exec\",1,2]"),0);
        assert_eq!(imp.verify("[\"add\",9223372036854775807,1]"),0);
    }
    #[test]
    fn conditionals_validate_both_branches_but_evaluate_only_selected_branch(){
        let v=json!(["if",1,7,["add",9223372036854775807i64,1]]);
        assert!(valid(&v,0));
        assert_eq!(eval(&v,0,0,0),Some(7));
        assert!(!valid(&json!(["if",1,7,["exec",1,2]]),0));
    }

    #[test]
    fn mcp_exact_values_and_order(){
        let seed=1234;let fixture=Fixture::new(Scenario::Mcp,seed);
        let mut answers=vec![];
        for i in 1..=4{
            let resp=response(seed,&json!({"id":i,"method":"tools/call","params":{"name":"get_page","arguments":{"page":i}}})).unwrap();
            answers.push(resp["result"]["content"][0]["text"].as_str().unwrap().lines().find_map(|l|l.strip_prefix("TARGET=")).unwrap().to_owned());
        }
        assert_eq!(fixture.verify(&json!(answers).to_string()),4);
        answers.swap(0,1);
        assert_eq!(fixture.verify(&json!(answers).to_string()),2);
        assert!(response(seed,&json!({"method":"notifications/initialized"})).is_none());
    }
}
