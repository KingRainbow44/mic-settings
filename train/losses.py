"""What training holds against the network."""

import torch

from mix import STEMS
from net import FRAME_SAMPLES, WINDOW_SAMPLES
from score import MIN_CLICK_ENERGY
from training_mixes import SPEECH, find_pauses, frame_energy


def decibels(ratio):
    return 10 * torch.log10(ratio)


def power_of(spectra):
    return spectra.real**2 + spectra.imag**2


def compare(ours, wanted) -> tuple:
    """Compares two spectra with loud and quiet parts squeezed together."""
    power = power_of(ours) + 1e-9, power_of(wanted) + 1e-9
    sizes = [value**0.15 for value in power]
    apart = ours * (sizes[0] / power[0].sqrt()) - wanted * (sizes[1] / power[1].sqrt())
    difference = sizes[0] - sizes[1]
    spectral = 20 * difference.square().mean() + 8 * power_of(apart).mean()

    return spectral, 20 * (-difference).clamp(min=0).square().mean()


def sound_losses(cleaned, wanted, out, target, mix) -> dict:
    """Compares the output with the target in long windows, short windows and as a whole."""
    long = compare(*(spectra * FRAME_SAMPLES / WINDOW_SAMPLES**0.5 for spectra in (cleaned, wanted)))
    size, skip = 240, int(torch.randint(240, ()))
    window = torch.hann_window(size, device=out.device)
    short = compare(*(torch.fft.rfft(wav[:, skip:].unfold(-1, size, size) * window) / size**0.5
                      for wav in (out, target)))

    wrong, removed = (out - target).square().sum(1), (mix - target).square().sum(1)
    scale = torch.where(removed > 1e-6, removed, target.square().sum(1)) + 1e-6
    return {"spectral": long[0] + short[0], "eaten": long[1] + short[1],
            "wrong_db": 0.04 * decibels(wrong / scale + 3e-3).mean()}


def click_losses(out, target, mix, pauses) -> dict:
    """Holds what is wrong against what had to go, per frame and per pause."""
    wrong, removed = frame_energy(out - target), frame_energy(mix - target)
    heard = removed > removed.amax(-1, keepdim=True) * 1e-4 + 1e-8
    # Loud words would drown the pauses, so each click frame counts nearly the same.
    weight = heard * removed.clamp(min=1e-12) ** 0.25 * (0.4 + 2.6 * pauses)
    left_db = decibels((wrong + 1e-9) / (removed + 1e-9) + 2e-3)
    per_clip = (weight * left_db).sum(-1) / (weight.sum(-1) + 1e-9)
    has_clicks = heard.any(-1)

    before, after = (removed * pauses).sum(-1), (wrong * pauses).sum(-1)
    in_pause = before > MIN_CLICK_ENERGY
    pause_db = decibels((after + 1e-9) / (before + 1e-9) + 2e-3)
    return {"click_frames": 0.012 * (per_clip * has_clicks).sum() / len(out),
            "pauses": 0.025 * (pause_db * in_pause).sum() / len(out)}


def lost_loss(net, stem_spectra, switches, gains, taps, last_low=None):
    """Applies the same gains to each stem alone, and punishes a sound to keep that goes."""
    kept = torch.cat([torch.ones_like(switches[:, :2]), 1 - switches], 1).bool()
    kept &= stem_spectra.abs().square().sum((-1, -2)) > 1e-6
    which, kind = kept.nonzero(as_tuple=True)
    spectra = stem_spectra[which, kind]
    after = net.apply_to(spectra, gains[which], taps[which], None if last_low is None else last_low[which, kind])

    before = power_of(spectra).sum(-1)
    weight = before**0.5
    weight = weight / (weight.sum(-1, keepdim=True) + 1e-9)
    lost_db = (decibels((before + 1e-9) / (power_of(after).sum(-1) + 1e-9)) - 0.5).clamp(0, 25)
    wrong_share = (power_of(after - spectra).sum(-1) / (before + 1e-9)).clamp(max=4)
    importance = torch.where(kind == SPEECH, 0.8, 1.0)
    return (importance * (weight * (0.03 * lost_db + 0.3 * wrong_share)).sum(-1)).sum() / len(stem_spectra)


def share_loss(net, quiz, hidden, stem_spectra):
    """Asks which stem owns each band, so the network learns every class at any switch."""
    power = (power_of(stem_spectra) @ net.gather).permute(0, 2, 3, 1)
    total = power.sum(-1)
    guess = quiz(hidden).unflatten(-1, (net.sizes.bands, len(STEMS))).log_softmax(-1)
    heard = total > 1e-9

    return -((power / (total[..., None] + 1e-12) * guess).sum(-1) * heard).sum() / heard.sum()


def all_losses(net, quiz, stems, target, switches, past=None) -> tuple[dict, dict]:
    """Goes on from what the last call returned as the past. No gradient reaches back into that."""
    past, mix = past or {}, stems.sum(1)
    with torch.no_grad():
        last_input, last_low = past.get("input"), past.get("low")
        frames = net.spectra(mix, None if last_input is None else last_input.sum(1))[0]
        stem_spectra = net.spectra(stems, last_input)[1]
        stays = torch.cat([torch.ones_like(switches[:, :2]), 1 - switches], 1)
        wanted = (stem_spectra * stays[..., None, None]).sum(1)
        pauses = find_pauses(stems[:, SPEECH])[:, :-1]

    spectra = stem_spectra.sum(1)
    gains, taps, hidden, memory = net.decide(frames, spectra, switches, past.get("memory"))
    cleaned = net.apply_to(spectra, gains, taps, None if last_low is None else last_low.sum(1))
    # The first frame of the output still belongs to the step before.
    out = net.sound(cleaned)[0][:, FRAME_SAMPLES:]
    target, mix = target[:, :-FRAME_SAMPLES], mix[:, :-FRAME_SAMPLES]
    # A copy, or the last frame would hold the whole piece in memory.
    new_past = {"input": stems[..., -FRAME_SAMPLES:].clone(), "low": net.newest_low(stem_spectra, last_low).clone(),
                "memory": {name: value.detach() for name, value in memory.items()}}

    parts = sound_losses(cleaned, wanted, out, target, mix) | click_losses(out, target, mix, pauses) | {
        "lost": lost_loss(net, stem_spectra, switches, gains, taps, last_low),
        "share": 0.1 * share_loss(net, quiz, hidden, stem_spectra),
    }
    return parts, new_past
