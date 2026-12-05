// Concatenated after guarded-images.ts by the protected Rust launcher.
// No arbitrary code, file path, URL, credentials or provider requests.
import {readFile,writeFile} from "node:fs/promises";
import {createRequire} from "node:module";
import {pathToFileURL} from "node:url";

const entry=process.argv[2];
const requireFromPi=createRequire(entry);
let resize;
try{
    const sdk=await import(pathToFileURL(requireFromPi.resolve("@earendil-works/pi-coding-agent")).href);
    if(typeof sdk.resizeImage==="function")resize=sdk.resizeImage;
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
