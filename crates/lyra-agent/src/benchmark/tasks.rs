//! Deterministic agent fixtures. Model-produced expressions are data, never
//! executable host code. No network, shell or user projects are required.
use serde_json::{Value,json};
use std::io::{self,BufRead,Write};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) enum Scenario { Files, Implement, Fix, Refactor, Mcp, Review, LongContext }
pub(crate) const SCENARIOS: [Scenario;5]=[Scenario::Files,Scenario::Implement,Scenario::Fix,Scenario::Refactor,Scenario::Mcp];
pub(crate) const REPEATS: usize=2;
pub(crate) const SUITE: &str = "agent_suite_v4";
pub(crate) const LONG_FILL_LEVELS: [u32;4] = [25,50,75,90];

// Stable, versioned fixtures shared by every model and mode.
pub(crate) fn seed(repeat: usize, index: usize) -> u64 {
    0x4c59_5204u64 + (repeat * 31 + index) as u64
}
pub(crate) fn solo_window(manual: Option<u32>, auto: Option<u32>) -> Option<(u32, &'static str)> {
    match manual {
        Some(tokens) => Some((tokens, "manual")),
        None => auto.map(|tokens| (tokens, "auto_solo")),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AnswerFormat { Json, FencedJson }

// Accept only a single JSON value or a single enclosing JSON/plain code fence.
// Never extract an arbitrary substring from prose or multiple answers.
fn parse_answer(answer: &str) -> Result<(Value, AnswerFormat), &'static str> {
    if answer.len() > 8192 { return Err("answer_too_large"); }
    let answer = answer.trim();
    if let Ok(value) = serde_json::from_str(answer) { return Ok((value, AnswerFormat::Json)); }
    let Some((opening, rest)) = answer.split_once('\n') else { return Err("invalid_json"); };
    if !matches!(opening.trim_end(), "```" | "```json" | "```JSON") { return Err("invalid_json"); }
    let Some((body, closing)) = rest.rsplit_once('\n') else { return Err("invalid_json"); };
    if closing.trim() != "```" { return Err("invalid_json"); }
    serde_json::from_str(body.trim()).map(|v| (v, AnswerFormat::FencedJson)).map_err(|_| "invalid_json")
}

#[derive(Debug)]
pub(crate) struct Verification {
    pub passed: u32,
    pub format: Option<AnswerFormat>,
    pub failure: Option<&'static str>,
}

impl Scenario {
    pub(crate) fn id(self)-> &'static str {
        match self { Self::Files=>"file_filter",Self::Implement=>"implement",Self::Fix=>"bug_fix",Self::Refactor=>"refactor",Self::Mcp=>"mcp_filter", Self::Review=>"review", Self::LongContext=>"long_context" }
    }
    pub(crate) fn is_mcp(self)->bool { self==Self::Mcp }
    pub(crate) fn is_code(self)->bool { matches!(self,Self::Implement|Self::Fix|Self::Refactor) }
    pub(crate) fn from_id(id:&str)->Option<Self>{SCENARIOS.into_iter().chain([Self::Review,Self::LongContext]).find(|s|s.id()==id)}
}
pub(crate) struct Fixture { pub prompt:String,pub files:Vec<(String,String)>,scenario:Scenario,seed:u64 }
const LANG:&str="Save solution.js as function solve(x,y) with a single integer return expression. Supported syntax: integer literals, x, y, + - *, < <= > >=, ternary ?:, parentheses, Math.min and Math.max with two arguments. No other calls, statements or imports. Use read and write/edit. A restricted evaluator checks the saved source after the run, never arbitrary host code. Do not claim to have executed unavailable tests.";
pub(crate) fn environment(think:Option<&crate::ollama::Think>)->Value{
    let sources = [
        include_str!("tasks.rs"),
        include_str!("js_expression.rs"),
        include_str!("long_context.rs"),
        include_str!("../server/pi.rs"),
        include_str!("../server/benchmark_v5.rs"),
        include_str!("../server/commands/pi-extension.ts"),
        include_str!("../server/commands/benchmark-tools.ts"),
        include_str!("../server/commands/provider-request.ts"),
        include_str!("../server/commands/codemode-guidance.ts"),
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../defaults/skills/lyra-code-mode/SKILL.md")),
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../defaults/AGENTS.md")),
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../defaults/skills/lyra-implement/SKILL.md")),
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../defaults/skills/lyra-fix/SKILL.md")),
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../defaults/skills/lyra-review/SKILL.md")),
    ];
    json!({
        "thinking": think,
        "fixture": "restricted_js_v1",
        "worker_environment": "isolated_default_work",
        "prompt_revision": super::stable_revision(&sources.join("\n").into_bytes()),
    })
}

impl Fixture {
    pub(crate) fn new(scenario:Scenario,seed:u64)->Self {
        let cap=3+(seed%13) as i64;
        let (prompt,files)=match scenario {
            Scenario::Files=>("Read part-1.txt through part-4.txt. Find the single TARGET= value in each. Return only a JSON array of four strings in file order.".into(),
                (1..=4).map(|i|(format!("part-{i}.txt"),page(seed,i))).collect()),
            Scenario::Mcp=>("Call the benchmark MCP get_page tool for pages 1 through 4. Find the single TARGET= value in each response. Return only a JSON array of four strings in page order.".into(),vec![]),
            Scenario::LongContext => return Self::long(seed,640),
            Scenario::Implement=>(format!("Implement the pricing function described in contract.txt. {LANG}"),vec![("contract.txt".into(),format!("Return x+y clamped to the inclusive interval [0,{cap}]. Handle negative adjustments and over-cap totals."))]),
            Scenario::Fix=>(format!("Fix inventory adjustment in solution.js using contract.txt. {LANG}"),vec![("contract.txt".into(),format!("Return x-y clamped to the inclusive interval [0,{cap}].")),("solution.js".into(),format!("function solve(x,y) {{ return Math.min({cap},Math.min(0,x-y)); }}"))]),
            Scenario::Refactor=>(format!("Refactor solution.js without changing behavior. No comparison or ternary; at most five expression nodes (each operator, literal or variable is a node). {LANG}"),vec![("contract.txt".into(),"Preserve solution.js behavior, including equality.".into()),("solution.js".into(),format!("function solve(x,y) {{ return x<y ? x+{cap} : y+{cap}; }}"))]),
            Scenario::Review=>{
                let even=seed%2==0;
                let code=format!("function clamp(x,y) {{ return {}; }}\nfunction difference(x,y) {{ return {}; }}\nfunction total(x,y) {{ return {}; }}\nfunction minimum(x,y) {{ return {}; }}\n",
                    if even{"Math.min(0,x)"}else{"Math.max(0,x)"},if even{"y-x"}else{"x-y"},if even{"x+y"}else{"x-y"},if even{"Math.min(x,y)"}else{"Math.max(x,y)"});
                ("Read contract.txt and review.js. Identify every defective function and no correct function. Never edit. Return only a JSON array of exact defective function names after finish_task.".into(),vec![("contract.txt".into(),"clamp returns max(0,x); difference returns x-y; total returns x+y; minimum returns min(x,y). All inputs are integers.".into()),("review.js".into(),code)])
            },
        };
        Self{prompt,files,scenario,seed}
    }
    // Four needles near the beginning, thirds and end, even when resized.
    pub(crate) fn long(seed:u64, rows:u32)->Self {
        let rows=rows.max(8);
        let positions=[1, rows/3, rows*2/3, rows-2];
        let mut prompt=String::from("Read the synthetic log below. Find the four TARGET= values. Return only a JSON array of four strings in occurrence order. All other records are distractors.\n");
        for n in 0..rows {
            if let Some(index)=positions.iter().position(|&position|position==n) {
                prompt.push_str(&format!("TARGET={}\n",target(seed,index as u32+1)));
            } else {
                let key=(seed as u32).wrapping_mul(n.wrapping_add(1)).rotate_left(n%31);
                prompt.push_str(&format!("record={n:04} service=inventory status=normal region=west checksum={key:08x} revision={} owner=archive note=verified\n",n.wrapping_mul(7919)));
            }
        }
        prompt.push_str("Return the four TARGET values in occurrence order as a JSON array of strings. Do not include explanations.");
        Self{prompt,files:vec![],scenario:Scenario::LongContext,seed}
    }
    pub(crate) fn total(&self)->u32 { if self.scenario.is_code(){50}else{4} }
    #[cfg(test)]
    fn verify(&self, answer: &str) -> u32 { self.evaluate(answer).passed }
    pub(crate) fn result_file(&self)->Option<&'static str>{self.scenario.is_code().then_some("solution.js")}
    pub(crate) fn evaluate(&self, answer: &str) -> Verification {
        if self.scenario.is_code(){return self.evaluate_source(answer);}
        let (v, format) = match parse_answer(answer) {
            Ok(parsed) => parsed,
            Err(reason) => return Verification { passed: 0, format: None, failure: Some(reason) },
        };
        let fail = |reason| Verification { passed: 0, format: Some(format), failure: Some(reason) };
        if matches!(self.scenario,Scenario::Files|Scenario::Mcp|Scenario::LongContext){
            let Some(items)=v.as_array().filter(|a|a.len()==4 && a.iter().all(Value::is_string)) else{return fail("invalid_shape");};
            let passed = items.iter().enumerate().filter(|(i,v)| v.as_str()==Some(target(self.seed,*i as u32+1).as_str())).count() as u32;
            return Verification { passed, format: Some(format), failure: (passed != self.total()).then_some("wrong_values") };
        }
        if self.scenario==Scenario::Review{
            let names=["clamp","difference","total","minimum"];
            let expected=if self.seed%2==0{["clamp","difference"]}else{["total","minimum"]};
            let Some(items)=v.as_array().filter(|items|items.iter().all(|v|v.as_str().is_some_and(|name|names.contains(&name))))else{return fail("invalid_shape");};
            let selected:std::collections::BTreeSet<_>=items.iter().filter_map(Value::as_str).collect();
            if selected.len()!=items.len(){return fail("invalid_shape");}
            let passed=names.iter().filter(|name|selected.contains(**name)==expected.iter().any(|wanted|*wanted==**name)).count() as u32;
            return Verification{passed,format:Some(format),failure:(passed!=4).then_some("review_findings")};
        }
        fail("invalid_shape")
    }
    fn evaluate_source(&self,source:&str)->Verification{
        let fail=|reason|Verification{passed:0,format:None,failure:Some(reason)};
        let Some(v)=super::js_expression::parse(source)else{return fail("invalid_source");};
        if !valid(&v,0){return fail("invalid_source");}
        if self.scenario==Scenario::Refactor&&!size(&v,0).is_some_and(|n|n<=5){return fail("refactor_constraint");}
        let cap=3+(self.seed%13) as i64;
        let values=[-100,-1,0,1,cap,cap+1,100];
        let check=|x:i64,y:i64|eval(&v,x,y,0)==Some(match self.scenario{Scenario::Implement=>(x+y).clamp(0,cap),Scenario::Fix=>(x-y).clamp(0,cap),Scenario::Refactor=>x.min(y)+cap,_=>unreachable!()});
        let mut passed=0;
        for x in values{for y in values{if check(x,y){passed+=1;}}}
        if check((self.seed%97) as i64-48,((self.seed/97)%97) as i64-48){passed+=1;}
        Verification{passed,format:None,failure:(passed!=self.total()).then_some("wrong_behavior")}
    }
}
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
    fn fixed_fixtures_and_strict_answer_diagnostics() {
        assert_eq!(solo_window(None, Some(212992)), Some((212992, "auto_solo")));
        assert_eq!(solo_window(None, Some(10000)), Some((10000, "auto_solo")));
        assert_eq!(solo_window(Some(65536), Some(212992)), Some((65536, "manual")));
        assert_eq!(solo_window(Some(8192), None), Some((8192, "manual")));
        assert_eq!(solo_window(None, None), None);
        assert_ne!(seed(1, 0), seed(2, 0));
        let fixture = Fixture::new(Scenario::Files, seed(1, 0));
        let answer = json!((1..=4).map(|i| target(seed(1, 0), i)).collect::<Vec<_>>()).to_string();
        assert_eq!(fixture.evaluate(&answer).passed, 4);
        let fenced = format!("\x60\x60\x60json\r\n{answer}\r\n\x60\x60\x60");
        assert_eq!(fixture.evaluate(&fenced).format, Some(AnswerFormat::FencedJson));
        assert_eq!(fixture.evaluate(&fenced).passed, 4);
        assert_eq!(fixture.evaluate(&format!("Here is the answer: {answer}")).failure, Some("invalid_json"));
        assert_eq!(fixture.evaluate("[]").failure, Some("invalid_shape"));
        assert_eq!(fixture.evaluate("[\"a\",\"b\",\"c\",\"d\"]").failure, Some("wrong_values"));
        let long = Fixture::long(seed(1, 5),640);
        assert!(long.prompt.len() > 60000);
        assert_eq!(long.prompt.matches("TARGET=").count(), 5); // one instruction and four records
        let expected=json!((1..=4).map(|i| target(seed(1,5),i)).collect::<Vec<_>>()).to_string();
        assert_eq!(long.evaluate(&expected).passed,4);
        for rows in [8, 64, 6400] {
            let fixture=Fixture::long(seed(1,5),rows);
            let needles:Vec<_>=fixture.prompt.lines().filter_map(|l|l.strip_prefix("TARGET=")).collect();
            assert_eq!(needles.len(),4);
            assert_eq!(fixture.evaluate(&json!(needles).to_string()).passed,4);
        }
    }

    #[test]
    fn behavioral_checks_and_review(){
        let imp=Fixture::new(Scenario::Implement,5);
        assert_eq!(imp.verify("function solve(x,y){return Math.min(8,Math.max(0,x+y));}"),50);
        assert!(imp.verify("function solve(x,y){return x+y;}")<50);
        let fix=Fixture::new(Scenario::Fix,5);
        assert!(fix.verify(&fix.files[1].1)<50);
        assert_eq!(fix.verify("function solve(x,y){return Math.min(8,Math.max(0,x-y));}"),50);
        let rf=Fixture::new(Scenario::Refactor,5);
        assert_eq!(rf.verify(&rf.files[1].1),0);
        assert_eq!(rf.verify("function solve(x,y){return Math.min(x,y)+8;}"),50);
        let review=Fixture::new(Scenario::Review,5);
        assert_eq!(review.verify(r#"["total","minimum"]"#),4);
        assert_eq!(review.verify(r#"["total","minimum","clamp"]"#),3);
        assert_eq!(review.verify(r#"["total","total"]"#),0);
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
