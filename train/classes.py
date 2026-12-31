"""Which sounds are removed and which are kept."""

import re

REMOVE = ("keyboard", "mouse", "hiss")
# The labels of 'mic-settings record', and the class each one teaches.
OWNER_LABELS = {
    "typing": "keyboard",
    "mouse": "mouse",
    "room": "hiss",
    "speech": "speech",
    "keep": "keep",
}
# Two classes in one recording, so it's only there to listen to.
TEST_ONLY_LABEL = "speech_typing_test"

KEYBOARD_LABELS = {"Typing", "Computer_keyboard"}
HISS_LABELS = {"Mechanical_fan", "Hiss", "Air_conditioning"}

# A clip goes to the first group that matches, so the narrow groups come first.
KEEP_GROUPS = {
    "eating": {"Chewing_and_mastication", "Burping_and_eructation"},
    "drops_thumps": {"Coin_(dropping)", "Thump_and_thud", "Clunk", "Thunk"},
    "cutlery_dishes": {"Cutlery_and_silverware", "Dishes_and_pots_and_pans"},
    "glass_cups": {"Glass", "Chink_and_clink", "Shatter"},
    "drinking_pouring": {"Pour", "Drip", "Fill_(with_liquid)", "Gurgling", "Trickle_and_dribble"},
    "knocks_doors": {
        "Knock", "Slam", "Door", "Sliding_door", "Cupboard_open_or_close", "Drawer_open_or_close",
    },
    "taps_snaps": {"Tap", "Finger_snapping", "Clapping", "Crack", "Scissors", "Keys_jangling"},
    "handling": {"Crumpling_and_crinkling", "Writing", "Zipper_(clothing)"},
    "voice_sounds": {"Breathing", "Cough", "Sneeze", "Sigh", "Laughter"},
}
# The groups whose sounds can pass for a key or a mouse button.
CLICK_LIKE_GROUPS = ("drops_thumps", "cutlery_dishes", "glass_cups", "taps_snaps", "knocks_doors")

# Nobody can say which side these belong to, so they are on neither.
AMBIGUOUS_LABELS = {"Typewriter", "Camera", "Printer", "Cash_register", "Telephone_dialing_and_DTMF"}
BED_LABELS = {
    "Music", "Speech", "Singing", "Crowd", "Vehicle", "Engine", "Wind", "Rain", "Thunderstorm",
    "Ocean", "Stream", "Power_tool", "Microwave_oven", "Vacuum_cleaner", "Hair_dryer", "Steam",
    "Spray", "Boiling", "Frying_(food)", "Fire", "Train", "Water_tap_and_faucet",
    "Hubbub_and_speech_noise_and_speech_babble", "Conversation", "Alarm", "Buzz",
}
KEYBOARD_MAY_ALSO_HAVE = KEYBOARD_LABELS | {"Domestic_sounds_and_home_sounds"}
HISS_MAY_ALSO_HAVE = HISS_LABELS | {"Mechanisms", "Domestic_sounds_and_home_sounds"}

# The dev labels can be incomplete, the uploader's own words catch some of the rest.
COMPUTER_WORDS = re.compile(r"keyboard|typing|keystroke|mouse|laptop|computer", re.I)
MOUSE_WORDS = re.compile(r"mouse|mice", re.I)

# The only FSD50K clip that is a mouse click and nothing else, by its uploader's title.
FSD_MOUSE_CLIPS = {"333575"}


def classify(clip_id: str, labels: set[str], words: str) -> tuple[str, str] | None:
    """Returns the class and the group of an FSD50K clip, or nothing when it is left out."""
    if clip_id in FSD_MOUSE_CLIPS:
        return "mouse", "mouse"
    if labels & AMBIGUOUS_LABELS:
        return None
    keep_group = next((name for name, group in KEEP_GROUPS.items() if labels & group), None)
    is_keyboard = bool(labels & KEYBOARD_LABELS)
    is_hiss = bool(labels & HISS_LABELS)
    if (is_keyboard or is_hiss) and keep_group or is_keyboard and is_hiss:
        return None

    if is_keyboard:
        if labels - KEYBOARD_MAY_ALSO_HAVE or MOUSE_WORDS.search(words):
            return None
        return "keyboard", "keyboard"
    if is_hiss:
        return None if labels - HISS_MAY_ALSO_HAVE else ("hiss", "hiss")
    if keep_group is None or labels & BED_LABELS or COMPUTER_WORDS.search(words):
        return None
    return "keep", keep_group
