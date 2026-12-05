"""Regression checks for the three round-10 mutation-plant repairs."""
import runpy
import unittest
from pathlib import Path


class CurrentPlantAnchors(unittest.TestCase):
    def test_round10_plants_target_current_source_and_tests(self):
        here = Path(__file__).resolve().parent
        repo = here.parents[5]
        plants = runpy.run_path(str(here / 'engine_owner_plants.py'))['PLANTS']
        source = (here / 'engine_owner.rs').read_text()
        for name in ['stale-socket', 'provider-revoke', 'socket-ensure-validation']:
            plant, = [item for item in plants if item['name'] == name]
            self.assertIn('fn ' + plant['test'].rsplit('::', 1)[1] + '(', source)
            for path, old, _new in plant['edits']:
                self.assertEqual((repo / path).read_text().count(old), 1, (name, path, old))


if __name__ == '__main__':
    unittest.main()
