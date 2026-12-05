// Pure conversion for the post-admission guarded Pi RPC result.
// Keep image data in Pi image blocks, never in the JSON text summary.
export function guardedVisualContent(name, result) {
    if (name === "read" && typeof result.image === "string") {
        return [{ type: "image", data: result.image, mimeType: result.mime }];
    }
    if (name !== "call_mcp_tool" || !Array.isArray(result.result?.images)) return undefined;
    // pi_request unwraps the outer guarded result. The actual envelope
    // is {ok, server, name, result:{images,...}}.
    const payload = result.result;
    const images = payload.images;
    const summary = {...result,result:{...payload,images:images.map(({mimeType})=>({mimeType}))}};
    return [{type:"text",text:JSON.stringify(summary)}, ...images.map(({data,mimeType})=>({type:"image",data,mimeType}))];
}


// Client quality contract. Only these bounded image blocks reach the agent;
// full originals may be larger on the private Client -> Pi pipe.
const QUALITY_PROFILES = {
    preview: {maxWidth:1280,maxHeight:1280,maxBytes:512*1024,jpegQuality:80},
    high: {maxWidth:2560,maxHeight:2560,maxBytes:2*1024*1024,jpegQuality:95},
    original: {maxBytes:4*1024*1024},
};
const DEFAULT_RESULT_IMAGES = 1536*1024;
const MIME_TYPES = new Set(["image/png","image/jpeg","image/gif","image/webp"]);
const byteSize = data => Math.floor(data.length*3/4)-(data.endsWith("==")?2:data.endsWith("=")?1:0);
const validImage = (data,mime) => typeof data==="string" && data.length>0 && MIME_TYPES.has(mime);

async function prepareQualityImage(image,quality,budget,resize,canSee) {
    const {data,mimeType,lyra_image_id:id}=image;
    const metadata={image_id:id??null,requested_quality:quality,original_mime:mimeType,original_bytes:typeof data==="string"?byteSize(data):null};
    const omitted=reason=>({metadata:{...metadata,delivery:"omitted",reason}});
    if(!canSee)return omitted("This model is configured for text only. Enable image input for a vision-capable model or delegate visual analysis. No pixels were delivered.");
    if(!validImage(data,mimeType))return omitted("Unsupported image data.");
    const maxBytes=Math.min(budget,QUALITY_PROFILES[quality].maxBytes);
    if(quality==="original"){
        if(data.length>maxBytes)return omitted("Original exceeds the inline image budget; request high quality instead. No pixels were delivered.");
        return {metadata:{...metadata,delivery:"original",delivered_mime:mimeType,delivered_bytes:byteSize(data)},block:{type:"image",data,mimeType}};
    }
    if(maxBytes<4096)return omitted("The total visual result budget is exhausted. Request this image separately.");
    if(typeof resize!=="function"){
        // Compatibility with older installed Pi runtimes. Never claim that
        // a byte-identical result was compressed or that omitted pixels were seen.
        if(data.length<=maxBytes)return {metadata:{...metadata,delivery:"original",delivered_mime:mimeType,delivered_bytes:byteSize(data),note:"Image resizer unavailable in this Pi runtime."},block:{type:"image",data,mimeType}};
        return omitted("Image resizer unavailable in this Pi runtime; original exceeds the selected budget.");
    }
    let resized;
    try{resized=await resize(Buffer.from(data,"base64"),mimeType,{...QUALITY_PROFILES[quality],maxBytes});}
    catch{return omitted("Image preparation failed; no pixels were delivered.");}
    if(!resized||!validImage(resized.data,resized.mimeType)||resized.data.length>maxBytes)return omitted("Image could not be prepared within the requested budget.");
    const unchanged=resized.mimeType===mimeType&&resized.data===data;
    const dimensions={original_width:resized.originalWidth,original_height:resized.originalHeight,delivered_width:resized.width,delivered_height:resized.height};
    return {metadata:{...metadata,...dimensions,delivery:unchanged?"original":"compressed",delivered_mime:resized.mimeType,delivered_bytes:byteSize(resized.data),
        ...(!unchanged?{note:"This is a derived image, not the original. Fine detail may be lost."}:{}),
        ...(mimeType!=="image/jpeg"&&resized.mimeType==="image/jpeg"?{format_note:"JPEG conversion may lose transparency or animation; inspect the original if relevant."}:{})},
        block:{type:"image",data:resized.data,mimeType:resized.mimeType}};
}
function qualityNote(metadata){
    return JSON.stringify({image:metadata,quality_tool:metadata.image_id?"read_image_quality":"unavailable",guidance:metadata.image_id?
        "Request high or original quality using this image_id if needed or requested by the user. Original means byte-identical at Lyra's boundary; providers may apply their own processing. Do not claim to see omitted pixels.":
        "The original was not saved; requesting higher quality by ID is unavailable."});
}

export async function guardedQualityContent(name,result,resize,canSee=true){
    if((name==="read"||name==="read_image_quality")&&typeof result.image==="string"){
        const quality=result.lyra_quality??"preview";
        if(!Object.hasOwn(QUALITY_PROFILES,quality))return [{type:"text",text:"Unsupported image quality."}];
        const prepared=await prepareQualityImage({data:result.image,mimeType:result.mime,lyra_image_id:result.lyra_image_id},quality,QUALITY_PROFILES[quality].maxBytes,resize,canSee);
        return [{type:"text",text:qualityNote(prepared.metadata)},...(prepared.block?[prepared.block]:[])];
    }
    if(name!=="call_mcp_tool"||!Array.isArray(result.result?.images))return undefined;
    const payload=result.result;
    let remaining=DEFAULT_RESULT_IMAGES;
    const summaries=[],blocks=[];
    for(const image of payload.images){
        const prepared=await prepareQualityImage(image,"preview",remaining,resize,canSee);
        summaries.push(prepared.metadata);
        if(prepared.block){remaining-=prepared.block.data.length;blocks.push(prepared.block);}
    }
    const summary={...result,result:{...payload,images:summaries}};
    if(summaries.length)summary.result.image_quality_guidance="Image metadata is ordered as returned; image blocks are the non-omitted entries in that order. Compressed images may lose detail. Use read_image_quality with an image_id and high or original when needed or requested. Do not replay MCP to obtain higher quality. Providers may apply additional processing.";
    return [{type:"text",text:JSON.stringify(summary)},...blocks];
}
