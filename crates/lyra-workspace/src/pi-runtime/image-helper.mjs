// Concatenated after guarded-images.ts by the protected Rust launcher.
// No arbitrary code, file path, URL, credentials or provider requests.
import {readFile,writeFile} from "node:fs/promises";
import {createRequire} from "node:module";
import {pathToFileURL} from "node:url";
import {dirname,join} from "node:path";

const entry=process.argv[2];
const requireFromPi=createRequire(entry);
let resize;
try{
    // Pi exports its SDK for ESM only. Resolve its known package root
    // from the owner-validated CLI entry rather than CJS require.resolve.
    let directory=dirname(entry);
    for(let i=0;i<5;i++){
        try{
            const manifest=JSON.parse(await readFile(join(directory,"package.json"),"utf8"));
            if(manifest.name==="@earendil-works/pi-coding-agent"){
                const sdk=await import(pathToFileURL(join(directory,"dist","index.js")).href);
                if(typeof sdk.resizeImage==="function")resize=sdk.resizeImage;
                break;
            }
        }catch{}
        const parent=dirname(directory);
        if(parent===directory)break;
        directory=parent;
    }
}catch{}
async function cropper(){
    try{
        const photon=requireFromPi("@silvia-odwyer/photon-node");
        return photon.default??photon;
    }catch{return null;}
}
try{
    const request=JSON.parse(await readFile("image-input.json","utf8"));
    const {result,budget}=request;
    if(!Number.isSafeInteger(budget)||budget<1||budget>4*1024*1024)throw Error("Invalid image budget");
    const prepared=await prepareSharedImage(result,budget,resize,true,cropper);
    await writeFile("image-output.json",JSON.stringify(prepared),{flag:"wx",mode:0o600});
}catch{
    process.exitCode=1;
}
