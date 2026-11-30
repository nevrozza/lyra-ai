import { Type } from "@sinclair/typebox";
import * as fs from "node:fs";
import * as path from "node:path";

// This extension is used ONLY for synthetic benchmarks. No shell or user data.
export default function (pi) {
    const mode=process.env.LYRA_PI_BENCHMARK;
    const effort=process.env.LYRA_THINKING_EFFORT;
    if (process.env.LYRA_PI_CODE_MODE === "1") registerCodeModeGuidance(pi);
    const root=fs.realpathSync(process.cwd());
    const allowed=new Set(fs.readdirSync(root).filter(name=>/^(part-[1-4]\.txt|contract\.txt|input\.txt|review\.js|solution\.js)$/.test(name)));
    const writable=mode==="code"?"solution.js":mode==="check"?"result.txt":null;
    const versions=new Map();
    const isMcp=name=>process.env.LYRA_PI_MCP==="1"&&(name.startsWith("mcp__")||["list_mcp_resources","list_mcp_resource_templates","read_mcp_resource"].includes(name));
    pi.on("before_provider_request",({payload})=>{
        const request={...payload,max_tokens:-1};
        delete request.max_completion_tokens;
        if(effort){request.reasoning_effort=effort;if(request.reasoning)request.reasoning={...request.reasoning,effort};}
        return request;
    });
    function locate(input,write=false){
        const name=path.basename(input),target=path.join(root,name);
        if((input!==name&&path.resolve(input)!==target)||(write?name!==writable:!allowed.has(name)&&name!==writable))throw new Error("Path outside fixture scope");
        // Reject links even if dangling. Never follow a link out of the fixture.
        try{if(!fs.lstatSync(target).isFile())throw new Error("Not a regular fixture file");}catch(e){if(e.code!=="ENOENT")throw e;}
        return target;
    }
    const readText=target=>{const data=fs.readFileSync(target,"utf8");if(data.length>131072)throw new Error("Fixture size limit");return data;};
    const reply=(text,details={})=>({content:[{type:"text",text}],details});
    const descriptions=new Map();
    const register=(name,description,parameters,execute,extra={})=>{descriptions.set(name,description);pi.registerTool({name,label:name,description,parameters,executionMode:"sequential",...extra,async execute(_id,args){return execute(args);}});};
    register("read","Read a fixture file and record its version.",Type.Object({path:Type.String(),offset:Type.Optional(Type.Integer({minimum:1})),limit:Type.Optional(Type.Integer({minimum:1}))}),args=>{
        const target=locate(args.path),data=readText(target);
        const lines=data.split("\n"),offset=(args.offset??1)-1,end=offset+(args.limit??lines.length);
        if(offset===0&&end>=lines.length)versions.set(target,data);
        return reply(lines.slice(offset,end).join("\n"));
    });
    const direct={exposure:"model-only"};
    if(writable){
        const verify=target=>{if(fs.existsSync(target)&&versions.get(target)!==readText(target))throw new Error("READ_REQUIRED or FILE_CHANGED: reread whole fixture");};
        const save=(target,text)=>{if(text.length>8192)throw new Error("Fixture output size limit");fs.writeFileSync(target,text,"utf8");versions.set(target,text);return reply("Updated "+path.basename(target));};
        register("write","Create or replace a fully read fixture file.",Type.Object({path:Type.String(),content:Type.String()}),args=>{const target=locate(args.path,true);verify(target);return save(target,args.content);},direct);
        register("edit","Replace exact unique text in a fully read fixture file.",Type.Object({path:Type.String(),edits:Type.Array(Type.Object({oldText:Type.String(),newText:Type.String()}),{minItems:1})}),args=>{
            const target=locate(args.path,true);verify(target);let data=readText(target);
            for(const edit of args.edits){if(!edit.oldText||data.split(edit.oldText).length!==2)throw new Error("Edit must match exactly once");data=data.replace(edit.oldText,()=>edit.newText);}
            return save(target,data);
        },direct);
    }
    if(mode!=="check")register("finish_task","Record the actual completed or blocked outcome before final answer.",Type.Object({status:Type.Union([Type.Literal("completed"),Type.Literal("blocked")]),summary:Type.String({minLength:1,maxLength:2000})}),args=>reply("Outcome recorded",args),direct);
    const expected=["read",...(writable?["write","edit"]:[]),...(mode!=="check"?["finish_task"]:[]),...(process.env.LYRA_PI_CODE_MODE==="1"?["codemode"]:[])];
    pi.on("session_start",async(_event,ctx)=>{
        try {
            await pi.setActiveTools([...expected,...pi.getActiveTools().filter(isMcp)]);
            const active=pi.getActiveTools(), all=pi.getAllTools();
            if(expected.some(name=>!active.includes(name))||active.some(name=>!expected.includes(name)&&!isMcp(name))||[...descriptions].some(([name,description])=>!all.some(t=>t.name===name&&t.description===description))) throw new Error("Benchmark tool configuration mismatch");
            ctx.ui.notify(ctx.mode==="rpc"?"lyra:commands-ready":"lyra:commands-ready-legacy");
        } catch(error){ctx.ui.notify("lyra:tools-error:"+String(error));ctx.shutdown();}
    });
    pi.on("agent_end",(_event,ctx)=>ctx.shutdown());
}
