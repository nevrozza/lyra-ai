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
        if(mimeType==="image/png"){
            const info=pngRasterInfo(Buffer.from(data,"base64"));
            if(info){
                metadata.original_width=info.width;
                metadata.original_height=info.height;
            }
        }
        if(data.length>maxBytes)return omitted("Original exceeds the inline image budget; request high quality or original with a smaller pixel region for static PNG. No pixels were delivered.");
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
// Static, at-most-8-bit PNG only: no EXIF orientation ambiguity,
// animation frame selection or silent 16-bit -> 8-bit conversion.
const MAX_SOURCE_PIXELS=32*1024*1024;
function pngRasterInfo(bytes){
    if(bytes.length<33||!bytes.subarray(0,8).equals(Buffer.from([137,80,78,71,13,10,26,10]))
        ||bytes.readUInt32BE(8)!==13||bytes.toString("ascii",12,16)!=="IHDR")return null;
    const width=bytes.readUInt32BE(16),height=bytes.readUInt32BE(20),depth=bytes[24];
    let animated=false,orientation=false;
    for(let offset=33;offset+12<=bytes.length;){
        const length=bytes.readUInt32BE(offset),end=offset+12+length;
        if(end>bytes.length)return null;
        const type=bytes.toString("ascii",offset+4,offset+8);
        if(type==="acTL"||type==="fcTL"||type==="fdAT")animated=true;
        if(type==="eXIf")orientation=true;
        if(type==="IEND")return {width,height,depth,animated,orientation};
        offset=end;
    }
    return null;
}
function boundedRegion(region){
    if(!region||typeof region!=="object"||Object.keys(region).length!==4)return false;
    const {x,y,width,height}=region;
    return [x,y,width,height].every(Number.isSafeInteger)&&x>=0&&y>=0&&width>=1&&height>=1
        &&width<=2048&&height<=2048&&width*height<=1024*1024&&x+width<=16384&&y+height<=16384;
}

async function prepareOriginalRegion(result,canSee,loadCropper){
    const data=result.image,mime=result.mime,region=result.lyra_region;
    const metadata={image_id:result.lyra_image_id??null,requested_quality:"original",original_mime:mime,
        original_bytes:typeof data==="string"?byteSize(data):null,region,coordinate_space:"original_raster_pixels"};
    const omitted=reason=>({metadata:{...metadata,delivery:"omitted",reason}});
    if(!canSee)return omitted("This model is configured for text only. No pixels were delivered.");
    if(!boundedRegion(region))return omitted("Invalid region; use bounded integer coordinates in the original raster.");
    if(mime!=="image/png"||typeof data!=="string")return omitted("Original-pixel regions currently require static PNG; use full-image quality for other formats.");
    const bytes=Buffer.from(data,"base64"),info=pngRasterInfo(bytes);
    if(!info)return omitted("Invalid PNG structure; no pixels were delivered.");
    const {width,height,depth,animated,orientation}=info;
    metadata.original_width=width;metadata.original_height=height;
    if(animated||orientation||depth>8)return omitted("Animated, EXIF-oriented and 16-bit PNG regions are not supported; no pixels were delivered.");
    if(!width||!height||width>16384||height>16384||width*height>MAX_SOURCE_PIXELS)return omitted("Source exceeds the bounded raster decode budget.");
    const {x,y,width:w,height:h}=region;
    if(x+w>width||y+h>height)return omitted("Region exceeds original image bounds.");
    if(typeof loadCropper!=="function")return omitted("Image crop decoder unavailable in this Pi runtime.");
    let photon,source,cropped;
    try{
        photon=await loadCropper();
        if(!photon?.PhotonImage||typeof photon.crop!=="function")return omitted("Image crop decoder unavailable in this Pi runtime.");
        source=photon.PhotonImage.new_from_byteslice(bytes);
        if(source.get_width()!==width||source.get_height()!==height)return omitted("Decoded raster dimensions do not match the PNG header.");
        cropped=photon.crop(source,x,y,x+w,y+h);
        if(cropped.get_width()!==w||cropped.get_height()!==h)return omitted("Unexpected crop dimensions; no pixels were delivered.");
        const encoded=Buffer.from(cropped.get_bytes()).toString("base64");
        if(encoded.length>QUALITY_PROFILES.original.maxBytes)return omitted("Lossless crop exceeds the inline budget; request a smaller region. No pixels were delivered.");
        return {metadata:{...metadata,delivery:"original_region",delivered_width:w,delivered_height:h,delivered_mime:"image/png",
            delivered_bytes:byteSize(encoded),note:"Lossless PNG encoding of the selected decoded RGBA8 pixels, at 1:1 scale. This is a region, not the original file. Add region x/y to local coordinates; provider processing may still apply."},
            block:{type:"image",data:encoded,mimeType:"image/png"}};
    }catch{return omitted("Region decoding or encoding failed; no pixels were delivered.");}
    finally{try{cropped?.free();}catch{}try{source?.free();}catch{}}
}
function qualityNote(metadata){
    return JSON.stringify({image:metadata,quality_tool:metadata.image_id?"read_image_quality":"unavailable",guidance:metadata.image_id?
        "Request high or original quality using this image_id if needed or requested by the user. For static PNG, original plus region {x,y,width,height} returns an unscaled crop in original raster pixels. A full original is byte-identical at Lyra's boundary; providers may apply their own processing. Do not claim to see omitted pixels.":
        "The original was not saved; requesting higher quality by ID is unavailable."});
}

// Single-image contract shared by Work and the offline orchestrator helper.
// The caller supplies its remaining transport budget, not a new codec.
export async function prepareSharedImage(result,budget,resize,canSee=true,loadCropper){
    const quality=result.lyra_quality??"preview";
    if(!Object.hasOwn(QUALITY_PROFILES,quality))return {metadata:{delivery:"omitted",reason:"Unsupported image quality."}};
    if(result.lyra_region!==undefined){
        if(quality!=="original")return {metadata:{delivery:"omitted",reason:"Regions require original quality."}};
        const prepared=await prepareOriginalRegion(result,canSee,loadCropper);
        if(prepared.block&&prepared.block.data.length>budget){
            const {delivered_width,delivered_height,delivered_mime,delivered_bytes,note,...metadata}=prepared.metadata;
            return {metadata:{...metadata,delivery:"omitted",reason:"Lossless crop exceeds remaining inline budget; request a smaller region."}};
        }
        return prepared;
    }
    return prepareQualityImage({data:result.image,mimeType:result.mime,lyra_image_id:result.lyra_image_id},quality,budget,resize,canSee);
}
export async function guardedQualityContent(name,result,resize,canSee=true,loadCropper){
    if((name==="read"||name==="read_image_quality")&&typeof result.image==="string"){
        const quality=result.lyra_quality??"preview";
        if(!Object.hasOwn(QUALITY_PROFILES,quality))return [{type:"text",text:"Unsupported image quality."}];
        const prepared=await prepareSharedImage(result,QUALITY_PROFILES[quality].maxBytes,resize,canSee,loadCropper);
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
    if(summaries.length)summary.result.image_quality_guidance="Image metadata is ordered as returned; image blocks are the non-omitted entries in that order. Compressed images may lose detail. Use read_image_quality with an image_id and high or original when needed or requested. For static PNG, original with a region requests 1:1 pixels. Do not replay MCP to obtain higher quality. Providers may apply additional processing.";
    return [{type:"text",text:JSON.stringify(summary)},...blocks];
}


// User Chat has no tools. Select quality before the first inference;
// explicitly describe the pixels supplied, including any omissions.
export async function chatVisualPrompt(text,images,quality,resize,canSee=true){
    if(!Object.hasOwn(QUALITY_PROFILES,quality)||!Array.isArray(images)||images.length<1||images.length>4)throw new Error("Invalid Chat image prompt");
    const delivered=[],metadata=[];
    let remaining=8*1024*1024;
    for(const [index,image] of images.entries()){
        const prepared=await prepareQualityImage(image,quality,remaining,resize,canSee);
        metadata.push({attachment:index+1,...prepared.metadata});
        if(prepared.block){
            remaining-=prepared.block.data.length;
            delivered.push(prepared.block);
        }
    }
    const note=JSON.stringify({attachments:metadata,guidance:"Image blocks correspond to non-omitted attachments in order. A compressed image may lose detail; an omitted image was not seen. Original is byte-identical at Lyra's boundary; providers may process it. Chat has no tools; if more detail is required, ask the user to attach the original again with High or Original quality, or switch to Work."});
    return {text:text+"\n\nLyra attachment delivery metadata:\n"+note,images:delivered};
}
