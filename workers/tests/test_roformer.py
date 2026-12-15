"""Tests of the Roformer worker without the real models (DESIGN.md §6.3, §12).

Run with the analysis venv (torch, numpy, soundfile, einops)::

    {data}/venv/bin/python -m unittest discover -s workers/tests

Tiny random Roformers (same classes, a few kB) stand in for FV4, SW, dereverb and karaoke; the downloader is
tested against a local HTTP server.
"""

import functools
import hashlib
import http.server
import errno
import json
import os
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.error
from dataclasses import replace
from pathlib import Path
from unittest import mock

import numpy as np
import soundfile as sf
import torch

WORKERS = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(WORKERS))

from maatwerk_workers import dereverb, proto, separate_roformer, split_vocals  # noqa: E402
from maatwerk_workers.roformer import MODELS, configs, download  # noqa: E402
from maatwerk_workers.roformer.bs_roformer import BSRoformer  # noqa: E402
from maatwerk_workers.roformer.demix import chunk_starts, demix, load, window  # noqa: E402
from maatwerk_workers.roformer.mel_band_roformer import MelBandRoformer, mel_filter_bank  # noqa: E402
from maatwerk_workers.roformer import spectral  # noqa: E402
from maatwerk_workers.roformer.spectral import consistent, ratio_masked  # noqa: E402

SR = 44100

# The patterns of setup::looks_offline (crates/maatwerk/src/analysis/setup.rs): keep in step.
OFFLINE_PATTERNS = ("dns error", "failed to lookup address", "name or service not known",
                    "temporary failure in name resolution", "network is unreachable", "connection refused",
                    "client error (connect)", "error sending request", "urlopen error",
                    "failed to establish a new connection", "couldn't connect", "could not connect", "connectionerror")


def looks_offline(text: str) -> bool:
    return any(p in text.lower() for p in OFFLINE_PATTERNS)


class FakeModel(torch.nn.Module):
    """Stem k = (k + 1) × input; the output is cut to hop · ⌊t / hop⌋ samples like the real ones' istft."""

    def __init__(self, stems=1, hop=441):
        super().__init__()
        self.stems, self.hop = stems, hop

    def forward(self, x):
        n = self.hop * (x.shape[-1] // self.hop)
        out = torch.stack([(k + 1) * x[..., :n] for k in range(self.stems)], dim=1)
        return out[:, 0] if self.stems == 1 else out


def spec_for(stems=1, chunk=4410, overlap=2, hop=441):
    return configs.ModelSpec(name="fake", label="nep", arch="mel", kwargs={"stft_hop_length": hop}, chunk=chunk,
                             overlap=overlap, stems=tuple(f"s{k}" for k in range(stems)), file="x", sha256="",
                             size=0, urls=())


class DemixTest(unittest.TestCase):
    def test_window_is_hann_with_a_floor(self):
        w = window(1001).numpy()
        self.assertAlmostEqual(float(w.max()), 1.0, places=6)
        self.assertAlmostEqual(float(w[0]), 1e-4, places=8)
        self.assertAlmostEqual(float(w[-1]), 1e-4, places=8)
        np.testing.assert_allclose(w, w[::-1])
        self.assertGreaterEqual(float(w.min()), float(np.float32(1e-4)))

    def test_chunk_schedule_covers_the_song_and_ends_at_its_end(self):
        for length, chunk, step in [(100, 30, 15), (30, 30, 15), (10, 30, 15), (31, 30, 15), (1000, 300, 150)]:
            starts = chunk_starts(length, chunk, step)
            self.assertEqual(len(starts), len(set(starts)))
            self.assertEqual(starts[0], 0)
            self.assertEqual(min(starts[-1] + chunk, max(length, chunk)), max(length, chunk))
            covered = np.zeros(length, bool)
            for s in starts:
                covered[s:s + chunk] = True
            self.assertTrue(covered.all(), (length, chunk, step))

    def test_overlap_add_is_exact_for_an_identity_model(self):
        """Normalized overlap-add: an identity model gives the input back, at every length (no seams, no lost
        samples at the ends, chunks padded to the hop)."""
        rng = np.random.default_rng(1)
        for length in (1000, 4410, 4411, 9000, 30_001):
            mix = torch.from_numpy(rng.standard_normal((2, length)).astype(np.float32))
            for chunk, hop in ((4410, 441), (4500, 512)):
                out = demix(FakeModel(stems=2, hop=hop), spec_for(stems=2, chunk=chunk, hop=hop), mix)
                self.assertEqual(tuple(out.shape), (2, 2, length))
                torch.testing.assert_close(out[0], mix, rtol=1e-5, atol=1e-5)
                torch.testing.assert_close(out[1], 2 * mix, rtol=1e-5, atol=1e-5)

    def test_progress_per_chunk_and_cancel(self):
        seen = []
        mix = torch.zeros((2, 20_000))
        demix(FakeModel(), spec_for(), mix, lambda done, total: seen.append((done, total)))
        total = len(chunk_starts(20_000, 4410, 2205))
        self.assertEqual(seen, [(i, total) for i in range(total + 1)])

        def stop(done, total):
            if done == 2:
                raise proto.Cancelled()

        with self.assertRaises(proto.Cancelled):
            demix(FakeModel(), spec_for(), mix, stop)


def stft_whole(x):
    w = torch.hann_window(spectral.NFFT, periodic=True)
    return torch.stft(x, spectral.NFFT, spectral.HOP, window=w, center=True, pad_mode="constant",
                      return_complex=True)


def istft_whole(spec, length):
    w = torch.hann_window(spectral.NFFT, periodic=True)
    return torch.istft(spec, spectral.NFFT, spectral.HOP, window=w, center=True, length=length)


def consistent_whole(target, stems, rest="other"):
    """The whole-channel version (0.7 before the review round): the reference of the block-wise one."""
    stems = {k: v.clone() for k, v in stems.items()}
    for ch in range(target.shape[0]):
        residual = stft_whole(target[ch])
        specs = {k: stft_whole(v[ch]) for k, v in stems.items()}
        power = sum(s.real**2 + s.imag**2 for s in specs.values())
        power = torch.where(power > 0, power, torch.ones_like(power))
        for s in specs.values():
            residual -= s
        for k, s in specs.items():
            stems[k][ch] = istft_whole(s + residual * ((s.real**2 + s.imag**2) / power), target.shape[1])
    stems[rest] += target - sum(stems.values())
    return stems


class SpectralTest(unittest.TestCase):
    def test_blockwise_equals_the_whole_signal_stft(self):
        """Blocks of a few frames (many block borders), lengths on and off the hop, in place: the same result as
        torch.stft → torch.istft over the whole channel."""
        rng = np.random.default_rng(6)
        for block in (3, 7, spectral.BLOCK_FRAMES):
            for n in (500, 4096, 4097, 30 * 1024, 30 * 1024 + 333):
                target = torch.from_numpy(rng.standard_normal((2, n)).astype(np.float32))
                stems = {k: torch.from_numpy(rng.standard_normal((2, n)).astype(np.float32) * a)
                         for k, a in (("vocals", 0.3), ("drums", 0.5), ("other", 0.1))}
                want = consistent_whole(target, stems)
                with mock.patch.object(spectral, "BLOCK_FRAMES", block):
                    got = consistent(target, {k: v.clone() for k, v in stems.items()})
                    dry = ratio_masked(0.5 * stems["drums"], target, [stems["vocals"]])[0]
                for k in stems:
                    torch.testing.assert_close(got[k], want[k], rtol=0, atol=2e-6, msg=f"{block} {n} {k}")
                want_dry = torch.stack([
                    istft_whole(stft_whole(stems["vocals"][ch]) * torch.clamp(
                        stft_whole(0.5 * stems["drums"][ch]).abs() / stft_whole(target[ch]).abs(), max=1.0), n)
                    for ch in range(2)])
                torch.testing.assert_close(dry, want_dry, rtol=0, atol=2e-6, msg=f"{block} {n} dry")

    def test_consistent_stems_sum_to_the_target(self):
        rng = np.random.default_rng(2)
        target = torch.from_numpy(rng.standard_normal((2, 50_000)).astype(np.float32))
        stems = {k: torch.from_numpy(rng.standard_normal((2, 50_000)).astype(np.float32) * s)
                 for k, s in (("vocals", 0.3), ("drums", 0.5), ("other", 0.1))}
        before = float((target - sum(stems.values())).abs().max())
        out = consistent(target, stems)
        after = float((target - sum(out.values())).abs().max())
        self.assertGreater(before, 1.0)
        self.assertLess(after, 1e-5)

    def test_consistent_survives_tiny_power(self):
        """Cells whose total power is a denormal (a near-silent stem next to a silent one): no NaN (the first run
        on a real song wrote NaN as garbage: residual / power overflowed, then inf × 0)."""
        rng = np.random.default_rng(5)
        target = torch.from_numpy(rng.standard_normal((2, 20_000)).astype(np.float32))
        stems = {"vocals": torch.from_numpy(1e-22 * rng.standard_normal((2, 20_000)).astype(np.float32)),
                 "other": torch.zeros((2, 20_000))}
        out = consistent(target, stems)
        self.assertTrue(all(bool(torch.isfinite(v).all()) for v in out.values()))
        self.assertLess(float((target - sum(out.values())).abs().max()), 1e-5)

    def test_ratio_mask(self):
        rng = np.random.default_rng(3)
        wet = torch.from_numpy(rng.standard_normal((2, 40_000)).astype(np.float32))
        a, b = 0.25 * wet, 0.75 * wet
        same = ratio_masked(wet, wet, [a, b])  # dry = wet: mask 1
        torch.testing.assert_close(same[0], a, rtol=1e-4, atol=1e-4)
        torch.testing.assert_close(same[1], b, rtol=1e-4, atol=1e-4)
        silent = ratio_masked(torch.zeros_like(wet), wet, [a])  # nothing dry: silence
        self.assertLess(float(silent[0].abs().max()), 1e-6)
        half = ratio_masked(0.5 * wet, wet, [a])
        torch.testing.assert_close(half[0], 0.5 * a, rtol=1e-3, atol=1e-4)


class ProtoTest(unittest.TestCase):
    def test_error_codes(self):
        torch_oom = RuntimeError("[enforce fail at alloc_cpu.cpp:117] data. DefaultCPUAllocator: can't allocate "
                                 "memory: you tried to allocate 25165824000 bytes. Error code 12 (Cannot allocate "
                                 "memory)")
        self.assertEqual(proto._error_code(torch_oom), "oom")
        self.assertEqual(proto._error_code(MemoryError()), "oom")
        self.assertEqual(proto._error_code(RuntimeError("CUDA out of memory")), "oom")
        self.assertEqual(proto._error_code(proto.BadRequest("x")), "bad_request")
        self.assertEqual(proto._error_code(proto.Cancelled()), "cancelled")
        self.assertEqual(proto._error_code(RuntimeError("iets anders")), "internal")


class AudioIoTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def test_missing_or_unreadable_input_is_a_bad_request(self):
        with self.assertRaises(proto.BadRequest):
            separate_roformer.read_stereo(str(self.dir / "weg.flac"))
        junk = self.dir / "junk.flac"
        junk.write_bytes(b"geen audio" * 100)
        with self.assertRaises(proto.BadRequest):
            separate_roformer.read_stereo(str(junk))
        with self.assertRaises(proto.BadRequest):
            separate_roformer.read_stereo(str(self.dir))  # a folder

    def test_another_rate_is_resampled_and_mono_doubled(self):
        n = 48_000 * 2
        t = np.arange(n) / 48_000
        path = self.dir / "48k.wav"
        sf.write(path, (0.5 * np.sin(2 * np.pi * 1000 * t)).astype(np.float32), 48_000)
        x = separate_roformer.read_stereo(str(path))
        self.assertEqual(tuple(x.shape), (2, 2 * SR))
        self.assertEqual(x.dtype, torch.float32)
        torch.testing.assert_close(x[0], x[1])
        # Still a 1 kHz sine of amplitude 0.5 at 44.1 kHz (away from the edges).
        want = 0.5 * np.sin(2 * np.pi * 1000 * np.arange(2 * SR) / SR)
        self.assertLess(float(np.abs(x[0].numpy() - want)[1000:-1000].max()), 1e-3)

    def test_write_flac_in_blocks_clips_without_touching_the_input(self):
        rng = np.random.default_rng(7)
        audio = torch.from_numpy(0.6 * rng.standard_normal((2, 10_000)).astype(np.float32))
        before = audio.clone()
        path = self.dir / "x.flac"
        with mock.patch.object(separate_roformer, "WRITE_BLOCK", 999):
            separate_roformer.write_flac(str(path), audio)
        torch.testing.assert_close(audio, before, rtol=0, atol=0)
        data, sr = sf.read(path, dtype="float32")
        self.assertEqual((sr, data.shape), (SR, (10_000, 2)))
        want = np.clip(audio.numpy().T, -1.0, 1.0 - 2.0**-15)
        self.assertLess(float(np.abs(data - want).max()), 2**-15)
        audio[0, 5] = float("nan")
        with self.assertRaises(RuntimeError):
            separate_roformer.write_flac(str(self.dir / "nan.flac"), audio)

    def test_scale_stems_in_place(self):
        stems = {"a": torch.tensor([[0.5, -1.96]]), "b": torch.tensor([[1.0, 0.0]])}
        g = separate_roformer.scale_stems(stems)
        self.assertAlmostEqual(g, 0.5)
        torch.testing.assert_close(stems["a"], torch.tensor([[0.25, -0.98]]))
        quiet = {"a": torch.tensor([[0.1, -0.2]])}
        self.assertEqual(separate_roformer.scale_stems(quiet), 1.0)
        torch.testing.assert_close(quiet["a"], torch.tensor([[0.1, -0.2]]))


class ModelTest(unittest.TestCase):
    def test_mel_bank_matches_librosa_values(self):
        """librosa.filters.mel(sr=44100, n_fft=2048, n_mels=60): band sizes the checkpoints were built with."""
        bank = mel_filter_bank(44100, 2048, 60)
        bank[0, 0] = bank[-1, -1] = 1.0
        support = bank > 0
        self.assertTrue(support.any(axis=0).all())
        sizes = support.sum(axis=1)
        # Computed with librosa 0.11.0 (the band_split sizes of FV4/dereverb are these × 4: stereo, re/im).
        self.assertEqual(int(sizes.sum()), 1979)
        self.assertEqual(sizes[:5].tolist(), [7, 6, 6, 6, 6])
        self.assertEqual(sizes[-3:].tolist(), [113, 122, 130])

    def test_transformer_in_groups_gives_the_same_result(self):
        from maatwerk_workers.roformer import attend

        torch.manual_seed(1)
        t = attend.Transformer(dim=16, depth=2, dim_head=8, heads=2, rotary_embed=attend.RotaryEmbedding(8)).eval()
        x = torch.randn(37, 50, 16)
        saved = attend.TOKENS_PER_PASS
        try:
            with torch.inference_mode():
                attend.TOKENS_PER_PASS = 0
                whole = t(x)
                attend.TOKENS_PER_PASS = 200  # groups of 4 sequences
                grouped = t(x)
        finally:
            attend.TOKENS_PER_PASS = saved
        torch.testing.assert_close(grouped, whole, rtol=1e-6, atol=1e-6)

    def test_tiny_models_run_and_reload(self):
        with tempfile.TemporaryDirectory() as d:
            for spec in tiny_specs(Path(d)).values():
                model = load(spec, Path(d) / spec.file)
                x = torch.randn(1, 2, spec.chunk)
                with torch.inference_mode():
                    y = model(x)
                n = spec.hop * (spec.chunk // spec.hop)
                want = (1, 2, n) if len(spec.stems) == 1 else (1, len(spec.stems), 2, n)
                self.assertEqual(tuple(y.shape), want)


def tiny_specs(directory: Path) -> dict:
    """FV4, SW, dereverb and karaoke as tiny random models (written to ``directory``), with real-shaped specs."""
    torch.manual_seed(0)
    mel = dict(dim=16, depth=1, stereo=True, num_stems=1, time_transformer_depth=1, freq_transformer_depth=1,
               num_bands=8, dim_head=8, heads=2, attn_dropout=0.0, ff_dropout=0.0, flash_attn=True,
               sample_rate=44100, mask_estimator_depth=2, stft_n_fft=2048, stft_hop_length=441,
               stft_win_length=2048)
    bs = dict(dim=16, depth=1, stereo=True, time_transformer_depth=1, freq_transformer_depth=1,
              freqs_per_bands=configs._BS_BANDS, dim_head=8, heads=2, flash_attn=True, stft_n_fft=2048,
              stft_hop_length=512, stft_win_length=2048)
    out = {}
    for name, spec in MODELS.items():
        if spec.arch == "mel":
            kwargs, model = mel, MelBandRoformer(**mel)
        else:
            kwargs = dict(bs, num_stems=len(spec.stems))
            model = BSRoformer(**kwargs)
        path = directory / spec.file
        torch.save(model.state_dict(), path)
        data = path.read_bytes()
        chunk = 22_050 if spec.arch == "mel" else 25_600
        out[name] = replace(spec, kwargs=kwargs, chunk=chunk, sha256=hashlib.sha256(data).hexdigest(),
                            size=len(data), urls=())
    return out


class FakeJob(proto.Job):
    def __init__(self):
        self.messages = []
        self.event = threading.Event()
        super().__init__(self, "t", self.event)

    def send(self, msg):  # the channel
        self.messages.append(msg)


class WorkerTest(unittest.TestCase):
    """``separate`` (fv4_sw), ``dereverb`` and ``split_vocals`` end to end with the tiny models."""

    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        cls.dir = Path(cls.tmp.name)
        (cls.dir / "models" / "roformer").mkdir(parents=True)
        cls.specs = tiny_specs(cls.dir / "models" / "roformer")
        rng = np.random.default_rng(4)
        t = np.arange(3 * SR) / SR
        voice = 0.4 * np.sin(2 * np.pi * 220 * t) * (1 + 0.5 * np.sin(2 * np.pi * 3 * t))
        band = 0.5 * rng.standard_normal(len(t)) * np.exp(-((t % 0.5) * 8))
        mix = np.stack([voice + band, voice + 0.8 * band], axis=1)
        mix = (0.9 / np.abs(mix).max() * mix).astype(np.float32)  # libsndfile wraps samples beyond full scale
        cls.mix = mix
        cls.input = cls.dir / "canonical.flac"
        sf.write(cls.input, mix, SR, subtype="PCM_16")

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def env(self):
        return mock.patch.dict(os.environ, {"MAATWERK_MODELS": str(self.dir / "models"), "OMP_NUM_THREADS": "2"})

    def models(self):
        return mock.patch.dict(MODELS, self.specs)

    def out_dir(self, name):
        d = self.dir / name
        d.mkdir()
        return d

    def test_separate_returns_six_stems_that_sum_to_the_mix(self):
        job, out = FakeJob(), self.out_dir("sep")
        with self.env(), self.models():
            result = separate_roformer.separate({"input": str(self.input), "out_dir": str(out)}, job)
        roles = ["vocals", "drums", "bass", "guitar", "piano", "other"]
        self.assertEqual(sorted(result["files"]), sorted(roles))
        self.assertEqual(result["sample_rate"], SR)
        g = result["gain"]
        self.assertTrue(0 < g <= 1, g)
        stems = {}
        for role, name in result["files"].items():
            self.assertEqual(name, f"{role}.flac")
            data, sr = sf.read(out / name, dtype="float32", always_2d=True)
            self.assertEqual((sr, data.shape), (SR, self.mix.shape))
            self.assertEqual(sf.info(out / name).subtype, "PCM_16")
            self.assertLessEqual(float(np.abs(data).max()), 0.98 + 1e-4)
            stems[role] = data
        mix16, _ = sf.read(self.input, dtype="float32")
        total = sum(stems.values()) / g
        self.assertLess(float(np.abs(total - mix16).max()), 6 * 2**-15 / g + 1e-4)
        fractions = [m["progress"] for m in job.messages if "progress" in m]
        self.assertEqual(fractions, sorted(fractions))
        self.assertEqual(fractions[-1], 1.0)
        self.assertTrue(any("zang" in m.get("message", "") for m in job.messages))
        self.assertTrue(result["provider_version"].startswith("roformer"))

    def test_separate_is_deterministic(self):
        a, b = self.out_dir("det-a"), self.out_dir("det-b")
        with self.env(), self.models():
            separate_roformer.separate({"input": str(self.input), "out_dir": str(a)}, FakeJob())
            separate_roformer.separate({"input": str(self.input), "out_dir": str(b)}, FakeJob())
        for name in os.listdir(a):
            self.assertEqual((a / name).read_bytes(), (b / name).read_bytes(), name)

    def test_separate_stops_when_cancelled(self):
        job, out = FakeJob(), self.out_dir("cancel")
        job.event.set()
        with self.env(), self.models(), self.assertRaises(proto.Cancelled):
            separate_roformer.separate({"input": str(self.input), "out_dir": str(out)}, job)

    def test_separate_resamples_another_rate(self):
        """An old imported stem at 48 kHz: resampled (soxr), the stems at 44.1 kHz."""
        path, out = self.dir / "48k.flac", self.out_dir("48k")
        sf.write(path, (0.5 * np.sin(2 * np.pi * 330 * np.arange(48_000) / 48_000)).astype(np.float32), 48_000)
        with self.env(), self.models():
            result = separate_roformer.separate({"input": str(path), "out_dir": str(out)}, FakeJob())
        self.assertEqual(result["sample_rate"], SR)
        for name in result["files"].values():
            info = sf.info(out / name)
            self.assertEqual((info.samplerate, info.frames, info.channels), (SR, SR, 2))

    def test_missing_input_is_a_bad_request_before_any_download(self):
        out = self.out_dir("missing")
        with self.env(), mock.patch.object(separate_roformer, "prepare") as prepare:
            with self.assertRaises(proto.BadRequest):
                separate_roformer.separate({"input": str(self.dir / "weg.flac"), "out_dir": str(out)}, FakeJob())
        with self.env(), mock.patch.object(dereverb, "prepare") as prepare2, \
                mock.patch.object(split_vocals, "prepare") as prepare3:
            with self.assertRaises(proto.BadRequest):
                dereverb.dereverb({"vocals": str(self.dir / "weg.flac"), "out_dir": str(out)}, FakeJob())
            with self.assertRaises(proto.BadRequest):
                split_vocals.split_vocals({"vocals": str(self.dir / "weg.flac"), "out_dir": str(out)}, FakeJob())
        prepare.assert_not_called()
        prepare2.assert_not_called()
        prepare3.assert_not_called()

    def test_split_vocals(self):
        out = self.out_dir("split")
        vocals = self.dir / "vocals.flac"
        dry = self.dir / "vocals_dry.flac"
        sf.write(vocals, 0.8 * self.mix, SR, subtype="PCM_16")
        sf.write(dry, 0.5 * self.mix, SR, subtype="PCM_16")
        with self.env(), self.models():
            result = split_vocals.split_vocals({"vocals": str(vocals), "vocals_dry": str(dry), "out_dir": str(out)},
                                               FakeJob())
            only = split_vocals.split_vocals({"vocals": str(vocals), "out_dir": str(self.out_dir("split2"))},
                                             FakeJob())
        self.assertEqual(sorted(result["files"]),
                         ["vocals_backing", "vocals_backing_dry", "vocals_lead", "vocals_lead_dry"])
        self.assertEqual(sorted(only["files"]), ["vocals_backing", "vocals_lead"])
        self.assertNotIn("gain", result)
        read = {k: sf.read(out / v, dtype="float32")[0] for k, v in result["files"].items()}
        v, _ = sf.read(vocals, dtype="float32")
        d, _ = sf.read(dry, dtype="float32")
        # The random karaoke model's "lead" is loud: compare where nothing was clipped (the worker logs those).
        ok = np.all([np.abs(x) < 0.999 for x in read.values()], axis=0)
        self.assertGreater(ok.mean(), 0.5)
        self.assertLess(float(np.abs(read["vocals_lead"] + read["vocals_backing"] - v)[ok].max()), 3 * 2**-15)
        # dry = 0.5 / 0.8 × vocals in every cell: the dry parts sum to the dry vocals.
        dry_sum = read["vocals_lead_dry"] + read["vocals_backing_dry"]
        self.assertLess(float(np.abs(dry_sum - d)[ok].max()), 0.01)

    def test_dereverb(self):
        vocals, lead, backing = self.dir / "dv.flac", self.dir / "dl.flac", self.dir / "db.flac"
        sf.write(vocals, 0.8 * self.mix, SR, subtype="PCM_16")
        sf.write(lead, 0.6 * self.mix, SR, subtype="PCM_16")
        sf.write(backing, 0.2 * self.mix, SR, subtype="PCM_16")
        out, out2 = self.out_dir("derev"), self.out_dir("derev2")
        with self.env(), self.models():
            only = dereverb.dereverb({"vocals": str(vocals), "out_dir": str(out)}, FakeJob())
            both = dereverb.dereverb({"vocals": str(vocals), "vocals_lead": str(lead),
                                      "vocals_backing": str(backing), "out_dir": str(out2)}, FakeJob())
            with self.assertRaises(proto.BadRequest):
                dereverb.dereverb({"vocals": str(vocals), "vocals_lead": str(lead), "out_dir": str(out)}, FakeJob())
        self.assertEqual(only["files"], {"vocals_dry": "vocals_dry.flac"})
        self.assertEqual(sorted(both["files"]), ["vocals_backing_dry", "vocals_dry", "vocals_lead_dry"])
        self.assertNotIn("gain", both)
        read = {k: sf.read(out2 / v, dtype="float32")[0] for k, v in both["files"].items()}
        self.assertEqual(read["vocals_dry"].shape, self.mix.shape)
        # Same model, same input: the same dry vocals with or without the parts.
        self.assertEqual((out / "vocals_dry.flac").read_bytes(), (out2 / "vocals_dry.flac").read_bytes())
        # Lead = 3 × backing in every cell, and both get the same mask: lead_dry = 3 × backing_dry.
        self.assertGreater(float(np.abs(read["vocals_lead_dry"]).max()), 0.01)
        self.assertLess(float(np.abs(read["vocals_lead_dry"] - 3 * read["vocals_backing_dry"]).max()), 1e-3)


class Handler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


class DownloadTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        (self.root / "www").mkdir()
        self.payload = os.urandom(3 * download.BLOCK + 123)
        (self.root / "www" / "model.ckpt").write_bytes(self.payload)
        (self.root / "www" / "bad.ckpt").write_bytes(b"x" * len(self.payload))
        handler = functools.partial(Handler, directory=str(self.root / "www"))
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.base = f"http://127.0.0.1:{self.server.server_address[1]}/"
        self.spec = configs.ModelSpec(name="t", label="test", arch="mel", kwargs={}, chunk=1, overlap=1, stems=(),
                                      file="model.ckpt", sha256=hashlib.sha256(self.payload).hexdigest(),
                                      size=len(self.payload), urls=(self.base + "model.ckpt",))
        self.dest = self.root / "models"

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.tmp.cleanup()

    def test_download_checks_and_renames(self):
        seen = []
        path = download.ensure(self.spec, self.dest, progress=lambda d, t: seen.append((d, t)))
        self.assertEqual(path.read_bytes(), self.payload)
        self.assertEqual(os.listdir(self.dest), ["model.ckpt"])
        self.assertEqual(seen[-1], (len(self.payload), len(self.payload)))
        self.assertTrue(download.present(self.spec, self.dest))
        # Present: no second download (the server is gone).
        self.server.shutdown()
        self.assertEqual(download.ensure(self.spec, self.dest), path)

    def test_wrong_checksum_or_missing_file_falls_back_to_the_next_url(self):
        spec = replace(self.spec, urls=(self.base + "bad.ckpt", self.base + "missing.ckpt", self.base + "model.ckpt"))
        self.assertEqual(download.ensure(spec, self.dest).read_bytes(), self.payload)
        spec = replace(self.spec, file="other.ckpt", urls=(self.base + "bad.ckpt",))
        with self.assertRaises(download.DownloadError) as e:
            download.ensure(spec, self.dest)
        self.assertIn("sha256", str(e.exception))
        self.assertFalse((self.dest / "other.ckpt").exists())
        self.assertFalse((self.dest / "other.ckpt.part").exists())

    def closed_port_url(self):
        with socket.socket() as s:  # a port nobody listens on
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
        return f"http://127.0.0.1:{port}/model.ckpt"

    def fails(self, spec):
        with self.assertRaises(download.DownloadError) as e:
            download.ensure(spec, self.dest)
        self.assertFalse((self.dest / f"{spec.file}.part").exists())
        return str(e.exception)

    def test_no_connection_reads_as_offline(self):
        text = self.fails(replace(self.spec, urls=(self.closed_port_url(), self.closed_port_url())))
        self.assertIn("could not connect", text)
        self.assertTrue(looks_offline(text), text)
        # A failed DNS lookup (mocked: no network needed), on every platform.
        gai = urllib.error.URLError(socket.gaierror(socket.EAI_NONAME, "Name or service not known"))
        with mock.patch("urllib.request.urlopen", side_effect=gai):
            text = self.fails(self.spec)
        self.assertIn("could not connect", text)
        self.assertTrue(looks_offline(text), text)

    def test_other_failures_do_not_read_as_offline(self):
        # A failed connect next to a 404 / a wrong checksum: the server was reachable.
        for second in ("missing.ckpt", "bad.ckpt"):
            text = self.fails(replace(self.spec, urls=(self.closed_port_url(), self.base + second)))
            self.assertFalse(looks_offline(text), text)
            self.assertIn("geen verbinding", text)
        # TLS: the server answered.
        tls = urllib.error.URLError(ssl.SSLCertVerificationError(1, "certificate verify failed"))
        with mock.patch("urllib.request.urlopen", side_effect=tls):
            text = self.fails(self.spec)
        self.assertFalse(looks_offline(text), text)
        self.assertIn("certificate", text)

    def test_a_timeout_halfway_is_not_offline(self):
        release = threading.Event()

        class Stall(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.send_header("Content-Length", "1000000")
                self.end_headers()
                self.wfile.write(b"x" * 1000)
                self.wfile.flush()
                release.wait(5)

            def log_message(self, *args):
                pass

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Stall)
        server.daemon_threads = True
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            url = f"http://127.0.0.1:{server.server_address[1]}/model.ckpt"
            with mock.patch.object(download, "TIMEOUT_S", 0.3):
                text = self.fails(replace(self.spec, urls=(url,)))
        finally:
            release.set()
            server.shutdown()
            server.server_close()
        self.assertFalse(looks_offline(text), text)
        self.assertIn("onderbroken", text)

    def test_a_full_disk_stops_at_once(self):
        small = mock.Mock(free=len(self.payload) - 1)
        with mock.patch("shutil.disk_usage", return_value=small), \
                mock.patch.object(download, "_fetch") as fetch:
            text = self.fails(self.spec)
        fetch.assert_not_called()
        self.assertIn("Niet genoeg schijfruimte om het model model.ckpt te downloaden (±0,1 GB nodig", text)
        # Full during the download: no second URL.
        full = OSError(errno.ENOSPC, "No space left on device")
        spec = replace(self.spec, urls=(self.base + "model.ckpt", self.base + "model.ckpt"))
        with mock.patch.object(download, "_fetch", side_effect=full) as fetch:
            text = self.fails(spec)
        self.assertEqual(fetch.call_count, 1)
        self.assertIn("Niet genoeg schijfruimte", text)
        self.assertFalse(looks_offline(text), text)

    def test_stale_part_files_are_removed(self):
        self.dest.mkdir()
        (self.dest / "old.ckpt.part").write_bytes(b"half")
        (self.dest / "keep.ckpt").write_bytes(b"model")
        download.ensure(self.spec, self.dest)
        self.assertEqual(sorted(os.listdir(self.dest)), ["keep.ckpt", "model.ckpt"])

    def test_cancel_removes_the_part_file(self):
        calls = [0]

        def check():
            calls[0] += 1
            if calls[0] == 2:
                raise proto.Cancelled()

        with self.assertRaises(proto.Cancelled):
            download.ensure(self.spec, self.dest, check=check)
        self.assertEqual(os.listdir(self.dest), [])

    def test_models_dir(self):
        with mock.patch.dict(os.environ, {"MAATWERK_MODELS": "/m", "HF_HOME": "/h"}):
            self.assertEqual(download.models_dir(), Path("/m/roformer"))
        with mock.patch.dict(os.environ, {"HF_HOME": "/h"}):
            os.environ.pop("MAATWERK_MODELS", None)
            self.assertEqual(download.models_dir(), Path("/h/roformer"))


class ProtocolTest(unittest.TestCase):
    """The dispatcher as the app runs it: ``python -I -m maatwerk_workers.separate``."""

    def run_worker(self, module, request):
        env = dict(os.environ, PYTHONPATH=str(WORKERS))
        # -I ignores PYTHONPATH: the editable install (the venv) or the worktree's path must provide the package.
        # Like the app, stdin stays open until the answer (EOF ends the worker within proto.EOF_EXIT_S).
        p = subprocess.Popen([sys.executable, "-m", module], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             stderr=subprocess.DEVNULL, text=True, env=env, cwd=str(WORKERS))
        msgs = []
        try:
            p.stdin.write(json.dumps(request) + "\n")
            p.stdin.flush()
            for line in p.stdout:
                if line.strip():
                    msgs.append(json.loads(line))
                    if "result" in msgs[-1] or "error" in msgs[-1]:
                        break
        finally:
            p.stdin.close()
            p.stdout.close()
            p.wait(timeout=120)
        return msgs

    def test_bad_requests(self):
        for module, method in (("maatwerk_workers.separate", "separate"),
                               ("maatwerk_workers.split_vocals", "split_vocals"),
                               ("maatwerk_workers.dereverb", "dereverb")):
            msgs = self.run_worker(module, {"v": 1, "id": "x", "method": method, "params": {"model": "fv4_sw"}})
            self.assertEqual(msgs[-1]["error"]["code"], "bad_request", msgs)

    def test_unknown_model_goes_to_demucs(self):
        with tempfile.TemporaryDirectory() as d:
            msgs = self.run_worker("maatwerk_workers.separate", {
                "v": 1, "id": "x", "method": "separate",
                "params": {"model": "geen_model", "input": os.path.join(d, "x.flac"), "out_dir": d}})
        self.assertIn("error", msgs[-1])


if __name__ == "__main__":
    unittest.main()
