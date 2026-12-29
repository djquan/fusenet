"""Run with python3 -I bench/test_run.py. No benchmark payloads are built."""

import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import run  # noqa: E402


class PostRecipes(unittest.TestCase):
    def test_the_next_run_recognises_the_recipes_saved_in_the_manifest(self):
        kit = run.Kit(None, None, None)
        recipes = {name: run.post_recipe(name, kit) for name in run.POSTS}
        saved = json.loads(json.dumps(recipes))
        for name, recipe in recipes.items():
            with self.subTest(name=name):
                self.assertEqual(saved[name], recipe)


if __name__ == "__main__":
    unittest.main()
