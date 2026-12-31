import tempfile
import unittest
from pathlib import Path
from unittest import mock

import numpy as np
import soundfile as sf

import listen
from classes import TEST_ONLY_LABEL
from listen import write_owner_pairs
from paths import RECORDINGS
from tests import made_up
from tests.test_net import random_net
from tests.test_score import Gain


class ListenTest(unittest.TestCase):
    def test_he_hears_each_take_from_a_fresh_start_and_after_his_room(self):
        made_up.data()
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(listen, "HISTORY_S", 2):
            write_owner_pairs(random_net(), Path(folder))
            take = next((RECORDINGS / TEST_ONLY_LABEL).glob("*.wav")).stem
            fresh, later = (sf.read(Path(folder) / f"{take}_{when}_out.wav")[0]
                            for when in ("from_a_fresh_start", "after_his_room"))
        self.assertEqual(len(fresh), len(later))
        self.assertGreater(np.abs(fresh - later).max(), 1e-4)

    def test_both_files_of_a_pair_line_up_and_the_room_is_heard_with_his_switches(self):
        made_up.data()
        candidate = Gain(1)
        candidate.listen = mock.Mock(return_value={"heard": 1})
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(listen, "HISTORY_S", 2):
            write_owner_pairs(candidate, Path(folder))
            outs = sorted(Path(folder).glob("*_out.wav"))
            for path in outs:
                heard, cleaned = (sf.read(path.with_name(path.name.replace("_out", f"_{kind}")))[0]
                                  for kind in ("in", "out"))
                self.assertLess(np.abs(heard - cleaned).max(), 1e-6, path.name)
        self.assertEqual(len(outs), 2)
        self.assertEqual([call.args[1] for call in candidate.listen.call_args_list], [(True, True, False)])

    def test_the_network_gets_a_recording_without_rumble_as_in_the_app(self):
        time_s = np.arange(5 * made_up.RATE_HZ) / made_up.RATE_HZ
        rumble = 0.1 * np.sin(2 * np.pi * 20 * time_s)
        path = RECORDINGS / TEST_ONLY_LABEL / "rumble.wav"
        path.parent.mkdir(parents=True, exist_ok=True)
        sf.write(path, rumble, made_up.RATE_HZ, subtype="FLOAT")
        self.addCleanup(path.unlink)

        with tempfile.TemporaryDirectory() as folder:
            write_owner_pairs(random_net(), Path(folder))
            heard, _ = sf.read(Path(folder) / "rumble_from_a_fresh_start_in.wav")
        self.assertLess(np.abs(heard[made_up.RATE_HZ:]).max(), 0.01)
