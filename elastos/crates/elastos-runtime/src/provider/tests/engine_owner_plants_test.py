"""Regression checks for all mutation-plant anchors."""
import runpy
import unittest
from pathlib import Path


class CurrentPlantAnchors(unittest.TestCase):
    def test_every_plant_targets_current_source(self):
        here = Path(__file__).resolve().parent
        repo = here.parents[5]
        plants = runpy.run_path(str(here / 'engine_owner_plants.py'))['PLANTS']
        for plant in plants:
            name = plant['name']
            for path, old, _new in plant['edits']:
                self.assertEqual((repo / path).read_text().count(old), 1, (name, path, old))


if __name__ == '__main__':
    unittest.main()
