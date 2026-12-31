"""Training mixes that never end, with hard cases: clicks in pauses, sounds to keep beside clicks."""

from copy import copy

import numpy as np
import soundfile as sf
import soxr
import torch
from scipy.ndimage import maximum_filter1d, uniform_filter1d
from scipy.signal import fftconvolve, sosfilt
from torch.utils.data import DataLoader, IterableDataset, get_worker_info

from classes import CLICK_LIKE_GROUPS
from data_prep import HIGHPASS, MAX_HISS_SPREAD_DB, RATE_HZ, frame_db
from mix import (
    AS_RECORDED_ODDS, CLICK_PEAK_DB, STEMS, Mixer, add_at, db_to_linear, random_decay_s, random_mic_ir, target_of,
)
from net import FRAME_SAMPLES, batch_axis
from paths import DATA
from score import GUARD_FRAMES, PAUSE_BELOW_PEAK_DB

SPEECH, KEEP, KEYBOARD, MOUSE, HISS = range(len(STEMS))
# Training takes one piece of this length per step.
STEP_S = 4
# How often each take is made at all, the scenes drop more of them.
ODDS = (0.85, 0.8, 0.85, 0.85, 1)
# In pieces. A room stays the same for up to three minutes.
LONGEST_TAKE = (8, 8, 8, 8, 45)
# (share, stems that are in, stems that are in more often than not, how often hiss is, shortest and longest)
RECIPES = (
    (0.30, (SPEECH,), (KEYBOARD, MOUSE), 0.3, 1, 15),
    (0.18, (KEEP,), (KEYBOARD, MOUSE), 0.3, 1, 15),
    (0.20, (SPEECH, KEEP), (KEYBOARD, MOUSE), 0.3, 1, 15),
    (0.17, (), (KEYBOARD, MOUSE), 0.3, 1, 15),
    (0.15, (), (), 0.8, 8, 45),
)
QUIET = len(RECIPES) - 1
# In pieces, that is ten minutes. Then the network starts from nothing again.
LONGEST_LIFE = 150
RAMP_SAMPLES = 480


class VariedMixer(Mixer):
    """Bends every recording further, the public data has only a few of the mouse."""

    def vary_speed(self, rng, wav):
        if rng.random() < 0.2:
            return wav
        return soxr.resample(wav, RATE_HZ * rng.uniform(0.72, 1.4), RATE_HZ, "MQ")

    def colour(self, rng, wav):
        if rng.random() < 0.4:
            return wav
        return fftconvolve(wav, fftconvolve(random_mic_ir(rng), random_mic_ir(rng)))[: len(wav)]

    def keep(self, rng, samples, used, groups):
        return self.colour(rng, super().keep(rng, samples, used, groups))

    def clicks(self, rng, name, samples, used):
        if name == "mouse" and rng.random() < 0.4:
            used.append("made up")
            out = made_up_mouse(rng, samples)
            return out * db_to_linear(rng.uniform(*CLICK_PEAK_DB)) / np.abs(out).max()

        first = self.colour(rng, quiet_floor(rng, super().clicks(rng, name, samples, used)))
        if rng.random() < 0.4:
            return first
        # Two clicks that land together sound like a button nobody recorded.
        second = self.colour(rng, quiet_floor(rng, super().clicks(rng, name, samples, used)))
        return first + rng.uniform(0.3, 1) * land_together(first, second)


def quiet_floor(rng, wav):
    """Lowers the noise between clicks, or the network knows a mouse by its recording."""
    if rng.random() < 0.4:
        return wav
    loudness = maximum_filter1d(np.abs(wav), 960)
    is_floor = loudness < loudness.max() * db_to_linear(rng.uniform(-36, -24))
    gain = np.where(is_floor, db_to_linear(rng.uniform(-40, -10)), 1).astype(np.float32)
    return wav * uniform_filter1d(gain, 480)


def made_up_mouse(rng, samples: int):
    """Makes a button out of a few short resonances and a burst of noise, a new one every time."""
    time_s = np.arange(int(0.05 * RATE_HZ)) / RATE_HZ
    count = rng.integers(2, 7)
    tones_hz = np.exp(rng.uniform(np.log(300), np.log(15000), count))
    decays_s = np.exp(rng.uniform(np.log(0.0004), np.log(0.006), count))
    noise_decay_s = np.exp(rng.uniform(np.log(0.0002), np.log(0.002)))

    def burst():
        levels, phases = rng.uniform(0.2, 1, count), rng.uniform(0, 2 * np.pi, count)
        tones = np.sin(2 * np.pi * tones_hz * time_s[:, None] + phases) * np.exp(-time_s[:, None] / decays_s)
        noise = rng.uniform(0.2, 2) * rng.standard_normal(len(time_s)) * np.exp(-time_s / noise_decay_s)
        return tones @ levels + noise

    out = np.zeros(samples, np.float32)
    held_s, release = rng.uniform(0.04, 0.2), rng.uniform(0.2, 1)
    at_s = rng.uniform(0, 1)
    while at_s < samples / RATE_HZ:
        level = rng.uniform(0.5, 1)
        add_at(out, level * burst(), int(at_s * RATE_HZ))
        add_at(out, level * release * burst(), int((at_s + held_s * rng.uniform(0.8, 1.25)) * RATE_HZ))
        at_s += held_s + rng.uniform(0.05, 1.5)

    # A clip that starts late can stay empty, and the caller divides by the peak.
    out[0] += 1e-6
    return out


def land_together(first, second):
    """Turns the second sound round in time until its clicks fall on those of the first."""
    step = 48
    levels = [np.sqrt((wav.reshape(-1, step) ** 2).sum(1)) for wav in (first, second)]
    match = np.fft.irfft(np.fft.rfft(levels[0]) * np.fft.rfft(levels[1]).conj(), len(levels[0]))
    return np.roll(second, int(match.argmax()) * step)


class Tapes(IterableDataset):
    """Yields the next piece of 'slots' recordings per class, and which are the owner's own."""

    def __init__(self, slots: int, seed: int):
        self.slots, self.seed = slots, seed

    def __iter__(self):
        others, worker = VariedMixer("train"), get_worker_info()
        owner, number = others.without(louder_rooms(others)), worker.id if worker else 0
        owner.as_recorded_odds, others.as_recorded_odds = 1, 0
        tapes = [play(owner if slot < owner_slots(self.slots) else others,
                      np.random.default_rng([self.seed, number, slot, kind]), kind)
                 for slot in range(self.slots) for kind in range(len(STEMS))]
        while True:
            wavs, as_recorded = zip(*map(next, tapes), strict=True)
            yield (torch.from_numpy(np.stack(wavs)).unflatten(0, (self.slots, -1)),
                   torch.tensor(as_recorded).unflatten(0, (self.slots, -1)), number)


def louder_rooms(mixer: Mixer) -> set[str]:
    """Finds the pieces of his room that are louder than the room in his other takes, like a fan."""
    def room_db(row):
        wav, _ = sf.read(DATA / row["path"], dtype="float32")
        return np.percentile(frame_db(sosfilt(HIGHPASS, wav) * float(row["recorded_gain"]), 4800), 10)

    pieces = [[row for name in names for row in mixer.pools[name].get("owner", [])]
              for names in (STEMS[:HISS], STEMS[HISS:])]
    sounds_db, rooms_db = ([room_db(row) for row in rows] for rows in pieces)
    if not sounds_db:
        return set()
    loudest_db = np.median(sounds_db) + MAX_HISS_SPREAD_DB
    return {row["path"] for row, level_db in zip(pieces[1], rooms_db, strict=True) if level_db > loudest_db}


def owner_slots(slots: int) -> int:
    """Returns how many of the slots, from the first on, play the owner's takes at his level."""
    return round(slots * AS_RECORDED_ODDS)


def some_length(share, longest, shortest=1):
    """Turns an even draw into 'shortest' up to 'longest', so that short and long ones come up alike."""
    return shortest * ((longest + 1.0) / shortest) ** share


def play(mixer: Mixer, rng, kind: int):
    """Yields one class piece by piece, and whether it is the owner's take at his level."""
    fade = (np.arange(240) / 240).astype(np.float32)
    while True:
        pieces = int(some_length(rng.random(), LONGEST_TAKE[kind]))
        wav, as_recorded = np.zeros(pieces * STEP_S * RATE_HZ, np.float32), False
        if rng.random() < ODDS[kind]:
            # What passes for a click has to be learned first, so it comes up more often.
            groups = CLICK_LIKE_GROUPS if rng.random() < 0.5 else None
            sound, whole = mixer.take(
                rng, STEMS[kind], len(wav), [], groups, random_mic_ir(rng), random_decay_s(rng))
            # The room he recorded with a sound stays out, his room takes play under it.
            wav, as_recorded = sound.astype(np.float32), whole is not None
            wav[:240] *= fade
            wav[-240:] *= fade[::-1]
        for piece in np.split(wav, pieces):
            yield piece, as_recorded


def tape_loader(slots: int, workers: int, seed: int) -> DataLoader:
    return DataLoader(Tapes(slots, seed), None, num_workers=workers, pin_memory=torch.cuda.is_available())


def frame_energy(wav):
    return wav.unflatten(-1, (-1, FRAME_SAMPLES)).square().sum(-1)


def find_pauses(speech):
    """The scorer's rule on a batch: 1 where a frame is between words, all 1 without speech."""
    voice = frame_energy(speech)
    is_voice = voice > voice.amax(-1, keepdim=True) * 10 ** (-PAUSE_BELOW_PEAK_DB / 10)
    is_voice = (is_voice & (voice > 1e-9)).float()[:, None]
    return 1 - torch.nn.functional.max_pool1d(is_voice, 2 * GUARD_FRAMES + 1, 1, GUARD_FRAMES)[:, 0]


def move_onto(stem, wanted, chosen):
    """Turns the chosen stems in time until most of their energy falls on the wanted frames."""
    energy = frame_energy(stem)
    match = torch.fft.irfft(torch.fft.rfft(wanted) * torch.fft.rfft(energy).conj(), n=energy.shape[-1])
    shift = torch.where(chosen, match.argmax(-1), 0) * FRAME_SAMPLES
    at = torch.arange(stem.shape[-1], device=stem.device)
    return stem.gather(-1, (at - shift[:, None]) % stem.shape[-1])


class Streams:
    """A batch of mixes that go on from step to step, the way the app hears a microphone all day."""

    def __init__(self, count: int, slots: int, device="cpu", generator=None):
        self.device, self.generator = device, generator
        # The owner's sounds meet in the same streams, or his clicks would hardly ever follow his room.
        is_his = torch.arange(slots, device=device) < owner_slots(slots)
        shuffled = (self.rand(slots, len(STEMS)) + 1.0 * ~is_his[:, None]).argsort(0)
        # Each stream keeps its five recordings for good, so no sound jumps between two steps.
        self.order = shuffled[torch.arange(count, device=device) * slots // count]
        self.scene_left = torch.zeros(count, dtype=torch.long, device=device)
        self.odds = torch.zeros(len(RECIPES), len(STEMS), device=device)
        for row, (_, always, often, hiss, *_) in enumerate(RECIPES):
            self.odds[row, list(always)], self.odds[row, list(often)], self.odds[row, HISS] = 1.0, 0.65, hiss
        self.levels = torch.zeros(count, len(STEMS), device=device)
        self.gains, self.is_in = torch.zeros_like(self.levels), torch.zeros_like(self.levels)
        self.switches = torch.zeros(count, 3, device=device)
        self.start_over()

    def start_over(self):
        self.life_left = torch.zeros_like(self.scene_left)
        # What the losses remember of the step before.
        self.past = None

    def state(self) -> dict:
        """Returns everything a resumed run needs to go on with the same streams."""
        return {name: value for name, value in vars(self).items() if name not in ("device", "generator", "odds")}

    def restore(self, state: dict) -> None:
        vars(self).update(onto(state, self.device))

    def rand(self, *shape):
        return torch.rand(*shape, generator=self.generator, device=self.device)

    def new_scenes(self, after_quiet):
        """Draws a scene for every stream: the stems in it, their levels, the switches and its length."""
        count, kinds = self.levels.shape
        shares = torch.tensor([share for share, *_ in RECIPES], device=self.device).repeat(count, 1)
        shares[after_quiet, QUIET] = 0
        recipe = torch.multinomial(shares, 1, generator=self.generator)[:, 0]
        shortest, longest = torch.tensor([row[-2:] for row in RECIPES], device=self.device)[recipe].T
        length = some_length(self.rand(count), longest, shortest).long()

        gain_db = self.rand(count, kinds) * 12 - 6 + self.rand(count, 1) * 12 - 8
        levels = ((self.rand(count, kinds) < 0.5) * 2 - 1) * 10 ** (gain_db / 20)
        switches = (self.rand(count, 3) < 0.6).float()
        switches[:, 1] = torch.where(self.rand(count) < 0.55, switches[:, 0], switches[:, 1])
        # The app runs the network with every switch off as well, so some streams hear that.
        some_on = switches.any(1, keepdim=True) | (self.rand(count, 1) < 0.3)
        switches = torch.where(some_on, switches, torch.ones_like(switches))
        is_in = (self.rand(count, kinds) < self.odds[recipe]).float()
        # Clicks after minutes of quiet are what fails in the app, so quiet always ends with some.
        lacks_clicks = after_quiet & ~is_in[:, [KEYBOARD, MOUSE]].any(1)
        is_in[lacks_clicks, KEYBOARD + (self.rand(int(lacks_clicks.sum())) < 0.5).long()] = 1
        return is_in, levels, switches, length

    def advance(self, tapes, as_recorded):
        """Takes the next piece of every recording. Returns new stems, target and switches."""
        kinds = torch.arange(len(STEMS), device=self.device)
        stems, as_recorded = tapes[self.order, kinds], as_recorded[self.order, kinds]
        count, _, samples = stems.shape

        is_fresh = self.life_left == 0
        life = some_length(self.rand(count), LONGEST_LIFE).long()
        self.life_left = torch.where(is_fresh, life, self.life_left) - 1
        self.past = forget(self.past, is_fresh)
        is_new = is_fresh | (self.scene_left == 0)
        is_in, levels, switches, length = self.new_scenes(~is_fresh & ~self.is_in[:, :HISS].any(1))
        # His microphone never hears a sound without the room.
        is_in[as_recorded[:, HISS] & is_in[:, :HISS].any(1), HISS] = 1
        self.is_in = torch.where(is_new[:, None], is_in, self.is_in)
        self.levels = torch.where(is_new[:, None], levels, self.levels)
        self.switches = torch.where(is_new[:, None], switches, self.switches)
        self.scene_left = torch.where(is_new, length, self.scene_left) - 1

        stems = self.move_clicks(stems)
        gains = self.is_in * torch.where(as_recorded, self.levels.sign(), self.levels)
        peak = (stems * gains[..., None]).sum(1).abs().amax(1).clamp(min=0.98) / 0.98
        gains = gains / peak[:, None]
        # A new scene begins somewhere in the piece, a new room or a peak at its start.
        at = torch.where(is_new & ~is_fresh, (self.rand(count) * (samples - RAMP_SAMPLES)).long(), 0)
        ramp = ((torch.arange(samples, device=self.device) - at[:, None]) / RAMP_SAMPLES).clamp(0, 1)
        before = torch.where(is_fresh[:, None], gains, self.gains)
        stems = stems * (before[..., None] + (gains - before)[..., None] * ramp[:, None])
        self.gains = gains

        return stems, target_of(stems, self.switches), self.switches

    def move_clicks(self, stems):
        # A turned stem is cut somewhere, but the cut has the sound of that stem's own floor.
        heard = stems * self.is_in[..., None]
        pauses, count = find_pauses(heard[:, SPEECH]), len(stems)
        has_speech = heard[:, SPEECH].abs().amax(-1) > 0
        clicks = [move_onto(stems[:, kind], pauses, has_speech & (self.rand(count) < 0.35))
                  for kind in (KEYBOARD, MOUSE)]
        beside = frame_energy(sum(clicks[n] * self.is_in[:, kind, None] for n, kind in enumerate((KEYBOARD, MOUSE))))
        keep = move_onto(stems[:, KEEP], beside.sqrt(), self.rand(count) < 0.4)
        return torch.stack([stems[:, SPEECH], keep, *clicks, stems[:, HISS]], 1)


def onto(state, device):
    if isinstance(state, dict):
        return {name: onto(value, device) for name, value in state.items()}
    return None if state is None else state.to(device)


def forget(past: dict | None, is_fresh) -> dict | None:
    """Clears what the chosen streams remember. Every state starts as zeros."""
    if past is None:
        return None

    def cleared(name, value):
        if isinstance(value, dict):
            return forget(value, is_fresh)
        shape = [1] * value.dim()
        shape[batch_axis(name)] = -1
        # Don't transpose here, a GRU on the GPU refuses memory with gaps.
        return value * ~is_fresh.view(shape)

    return {name: cleared(name, value) for name, value in past.items()}
