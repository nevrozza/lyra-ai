"""Lyra-owned ComfyUI collection nodes. No network or arbitrary path inputs."""
import json
import os
from pathlib import Path
import re
import wave

import folder_paths
import numpy as np
import torch
from PIL import Image, ImageOps

_MAX_FILES = 64
_MAX_FILE_BYTES = 256 * 1024 * 1024
_MAX_TOTAL_BYTES = 512 * 1024 * 1024
_MAX_PIXELS = 32 * 1024 * 1024
_MAX_AUDIO_SAMPLES = 32 * 1024 * 1024
_NAME = re.compile(r"[0-9a-f]{64}(?:\.normalized)?\.[a-z0-9]{1,16}", re.ASCII)


def _paths(files, extensions):
    # The environment is set only for a managed, isolated generation job.
    # Do not resolve arbitrary ComfyUI annotations, absolute paths or URLs.
    configured = os.environ.get("LYRA_STAGED_INPUT_DIRECTORY")
    if not configured:
        raise ValueError("Lyra collection loaders require a managed generation job")
    root = Path(configured).resolve(strict=True)
    if root != Path(folder_paths.get_input_directory()).resolve(strict=True):
        raise ValueError("Lyra collection input directory mismatch")
    if not isinstance(files, str) or len(files) > 32768:
        raise ValueError("Invalid Lyra filename collection")
    names = json.loads(files)
    if not isinstance(names, list) or not 1 <= len(names) <= _MAX_FILES:
        raise ValueError("Select between one and 64 staged media files")
    seen, paths, total = set(), [], 0
    for name in names:
        if not isinstance(name, str) or not _NAME.fullmatch(name) or name in seen:
            raise ValueError("Invalid or duplicate staged filename")
        seen.add(name)
        path = root / name
        if path.suffix[1:] not in extensions:
            raise ValueError("Unsupported collection media; configure input normalization")
        if path.is_symlink() or not path.is_file() or path.resolve(strict=True).parent != root:
            raise ValueError("Missing or unsafe staged media file")
        size = path.stat().st_size
        total += size
        if not 0 < size <= _MAX_FILE_BYTES or total > _MAX_TOTAL_BYTES:
            raise ValueError("Lyra collection byte budget exceeded")
        paths.append(path)
    return paths


class _Collection:
    CATEGORY = "Lyra/Media"
    FUNCTION = "load"

    @classmethod
    def INPUT_TYPES(cls):
        return {"required": {"files": ("STRING", {"default": "[]", "multiline": True})}}

    @classmethod
    def IS_CHANGED(cls, files):
        # Private input files belong to a job, never reuse another job's cache.
        return float("nan")


def _images(files):
    images, masks, pixels = [], [], 0
    for path in _paths(files, {"png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "gif", "avif"}):
        with Image.open(path, formats=["PNG", "JPEG", "WEBP", "BMP", "TIFF", "GIF", "AVIF"]) as image:
            if not 0 < image.width <= 4096 or not 0 < image.height <= 4096:
                raise ValueError("Lyra reference dimensions exceed 4096")
            pixels += image.width * image.height
            if pixels > _MAX_PIXELS:
                raise ValueError("Lyra decoded image collection exceeds pixel budget")
            image.seek(0)
            image = ImageOps.exif_transpose(image).convert("RGBA")
            rgba = np.asarray(image, dtype=np.float32) / 255.0
            images.append(torch.from_numpy(rgba[..., :3].copy()).unsqueeze(0))
            masks.append(torch.from_numpy((1.0 - rgba[..., 3]).copy()).unsqueeze(0))
    return images, masks


class LyraLoadImageList(_Collection):
    """Ordered IMAGE/MASK lists, preserving each reference's dimensions."""
    RETURN_TYPES = ("IMAGE", "MASK")
    RETURN_NAMES = ("images", "masks")
    OUTPUT_IS_LIST = (True, True)

    def load(self, files):
        return _images(files)


class LyraLoadImageBatch(_Collection):
    """One IMAGE batch for consumers that explicitly support batching."""
    RETURN_TYPES = ("IMAGE", "MASK")
    RETURN_NAMES = ("images", "masks")

    def load(self, files):
        images, masks = _images(files)
        if any(image.shape[1:] != images[0].shape[1:] for image in images):
            raise ValueError("Image batch requires equal dimensions; use Image List or explicit resizing")
        return torch.cat(images, dim=0), torch.cat(masks, dim=0)


class LyraLoadAudioList(_Collection):
    """Ordered AUDIO list. Accepts uncompressed PCM WAV."""
    RETURN_TYPES = ("AUDIO",)
    RETURN_NAMES = ("audio",)
    OUTPUT_IS_LIST = (True,)

    def load(self, files):
        result, samples = [], 0
        for path in _paths(files, {"wav"}):
            with wave.open(str(path), "rb") as audio:
                channels, frames = audio.getnchannels(), audio.getnframes()
                width, rate = audio.getsampwidth(), audio.getframerate()
                if not 1 <= channels <= 8 or not 1 <= rate <= 192000 or frames <= 0 or width not in (1, 2, 3, 4):
                    raise ValueError("Unsupported PCM WAV parameters")
                samples += frames * channels
                if samples > _MAX_AUDIO_SAMPLES:
                    raise ValueError("Lyra decoded audio collection exceeds sample budget")
                data = audio.readframes(frames)
                if len(data) != frames * channels * width:
                    raise ValueError("Truncated WAV reference")
            if width == 1:
                values = (np.frombuffer(data, dtype=np.uint8).astype(np.float32) - 128) / 128
            elif width == 3:
                parts = np.frombuffer(data, dtype=np.uint8).reshape(-1, 3).astype(np.int32)
                values = parts[:, 0] | (parts[:, 1] << 8) | (parts[:, 2] << 16)
                values = ((values ^ 0x800000) - 0x800000).astype(np.float32) / 8388608
            else:
                values = np.frombuffer(data, dtype="<i2" if width == 2 else "<i4").astype(np.float32) / (32768 if width == 2 else 2147483648)
            waveform = torch.from_numpy(values.reshape(-1, channels).T.copy()).unsqueeze(0)
            result.append({"waveform": waveform, "sample_rate": rate})
        return (result,)


class LyraOutputDirectory:
    """Resolve the current managed ComfyUI output directory at execution."""
    CATEGORY = "Lyra/Media"
    FUNCTION = "resolve"
    RETURN_TYPES = ("STRING",)
    RETURN_NAMES = ("directory",)

    @classmethod
    def INPUT_TYPES(cls):
        return {"required": {}}

    @classmethod
    def IS_CHANGED(cls):
        # A warm ComfyUI process can be reused with a different job directory.
        return float("nan")

    def resolve(self):
        root = Path(folder_paths.get_output_directory()).resolve(strict=True)
        if not root.is_dir():
            raise ValueError("Missing ComfyUI output directory")
        return (str(root),)


NODE_CLASS_MAPPINGS = {
    "LyraOutputDirectory": LyraOutputDirectory,
    "LyraLoadImageList": LyraLoadImageList,
    "LyraLoadImageBatch": LyraLoadImageBatch,
    "LyraLoadAudioList": LyraLoadAudioList,
}
NODE_DISPLAY_NAME_MAPPINGS = {
    "LyraOutputDirectory": "Lyra Output Directory",
    "LyraLoadImageList": "Lyra Load Image List",
    "LyraLoadImageBatch": "Lyra Load Image Batch",
    "LyraLoadAudioList": "Lyra Load Audio List",
}

# VIDEO is available on recent ComfyUI builds. Do not advertise a fake
# capability on older installations. Video objects are lazy, not frame batches.
try:
    from comfy_api.latest import InputImpl
    _video_from_file = InputImpl.VideoFromFile
except (ImportError, AttributeError):
    _video_from_file = None

if _video_from_file is not None:
    class LyraLoadVideoList(_Collection):
        RETURN_TYPES = ("VIDEO",)
        RETURN_NAMES = ("videos",)
        OUTPUT_IS_LIST = (True,)

        def load(self, files):
            return ([_video_from_file(str(path)) for path in _paths(files, {"mp4"})],)

    NODE_CLASS_MAPPINGS["LyraLoadVideoList"] = LyraLoadVideoList
    NODE_DISPLAY_NAME_MAPPINGS["LyraLoadVideoList"] = "Lyra Load Video List"
