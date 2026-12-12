"""Run with python; actual tensor tests also run when ComfyUI dependencies exist."""
import importlib.util
import json
import os
from pathlib import Path
import sys
import tempfile
import types
import unittest
from unittest.mock import patch
import wave

SOURCE = Path(__file__).resolve().parents[1] / "src/server/comfy_media_nodes.py"

try:
    import numpy as np
    import torch
    from PIL import Image
    HAS_MEDIA = True
except ImportError:
    HAS_MEDIA = False


class CollectionTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        env = patch.dict(os.environ, {"LYRA_STAGED_INPUT_DIRECTORY": str(self.root)})
        env.start()
        self.addCleanup(env.stop)
        deps = {"folder_paths": types.SimpleNamespace(get_input_directory=lambda: str(self.root))}
        if not HAS_MEDIA:
            deps.update(numpy=types.ModuleType("numpy"), torch=types.ModuleType("torch"),
                        PIL=types.SimpleNamespace(Image=None, ImageOps=None))
        # Video registration is tested using a minimal API contract, not a decoder.
        deps["comfy_api"] = types.ModuleType("comfy_api")
        deps["comfy_api.latest"] = types.SimpleNamespace(
            InputImpl=types.SimpleNamespace(VideoFromFile=lambda path: path))
        spec = importlib.util.spec_from_file_location("lyra_test_media", SOURCE)
        self.nodes = importlib.util.module_from_spec(spec)
        with patch.dict(sys.modules, deps):
            spec.loader.exec_module(self.nodes)

    def put(self, char, ext, data=b"test"):
        path = self.root / (char * 64 + "." + ext)
        path.write_bytes(data)
        return path

    def files(self, *paths):
        return json.dumps([p.name for p in paths])

    def test_order_and_path_policy(self):
        a = self.put("a", "png")
        b = self.put("b", "normalized.png")
        self.assertEqual(self.nodes._paths(self.files(b, a), {"png"}), [b, a])
        for bad in ([], [a.name, a.name], ["../" + a.name], [str(a)], ["https://example.test/a.png"],
                    ["c" * 64 + ".png"], [7], [a.name] * 65):
            with self.subTest(bad=bad), self.assertRaises((ValueError, FileNotFoundError)):
                self.nodes._paths(json.dumps(bad), {"png"})
        with self.assertRaises(ValueError):
            self.nodes._paths(self.files(a), {"wav"})
        with patch.dict(os.environ, {"LYRA_STAGED_INPUT_DIRECTORY": ""}), self.assertRaises(ValueError):
            self.nodes._paths(self.files(a), {"png"})

    def test_output_directory_follows_current_job(self):
        first = self.root / "job-a"
        second = self.root / "job-b"
        first.mkdir()
        second.mkdir()
        node = self.nodes.NODE_CLASS_MAPPINGS["LyraOutputDirectory"]()
        with patch.object(self.nodes.folder_paths, "get_output_directory", return_value=str(first), create=True):
            self.assertEqual(node.resolve(), (str(first.resolve()),))
        with patch.object(self.nodes.folder_paths, "get_output_directory", return_value=str(second), create=True):
            self.assertEqual(node.resolve(), (str(second.resolve()),))
        self.assertNotEqual(node.IS_CHANGED(), node.IS_CHANGED())

    def test_video_registry_and_order(self):
        a, b = self.put("a", "mp4"), self.put("b", "mp4")
        node = self.nodes.NODE_CLASS_MAPPINGS["LyraLoadVideoList"]
        self.assertEqual(node.OUTPUT_IS_LIST, (True,))
        self.assertEqual(node().load(self.files(b, a)), ([str(b), str(a)],))

    @unittest.skipUnless(HAS_MEDIA, "requires Pillow, NumPy and torch")
    def test_actual_images_and_batch(self):
        a, b = self.put("a", "png"), self.put("b", "png")
        Image.new("RGBA", (4, 3), (255, 0, 0, 128)).save(a)
        Image.new("RGB", (4, 3), (0, 255, 0)).save(b)
        images, masks = self.nodes.LyraLoadImageList().load(self.files(b, a))
        self.assertEqual(tuple(images[0].shape), (1, 3, 4, 3))
        self.assertAlmostEqual(images[0][0, 0, 0, 1].item(), 1)
        self.assertAlmostEqual(masks[1][0, 0, 0].item(), 1 - 128 / 255)
        batch, mask_batch = self.nodes.LyraLoadImageBatch().load(self.files(b, a))
        self.assertEqual(tuple(batch.shape), (2, 3, 4, 3))
        self.assertEqual(tuple(mask_batch.shape), (2, 3, 4))
        Image.new("RGB", (3, 3)).save(a)
        self.assertEqual(len(self.nodes.LyraLoadImageList().load(self.files(b, a))[0]), 2)
        with self.assertRaises(ValueError):
            self.nodes.LyraLoadImageBatch().load(self.files(b, a))

    @unittest.skipUnless(HAS_MEDIA, "requires NumPy and torch")
    def test_actual_pcm_audio(self):
        a = self.put("a", "wav")
        with wave.open(str(a), "wb") as w:
            w.setnchannels(2)
            w.setsampwidth(2)
            w.setframerate(16000)
            w.writeframes(np.array([0, 16384, -16384, 0], dtype="<i2").tobytes())
        (result,) = self.nodes.LyraLoadAudioList().load(self.files(a))
        self.assertEqual(result[0]["sample_rate"], 16000)
        self.assertEqual(tuple(result[0]["waveform"].shape), (1, 2, 2))
        self.assertAlmostEqual(result[0]["waveform"][0, 1, 0].item(), 0.5)


if __name__ == "__main__":
    unittest.main()
