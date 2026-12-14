import unittest

from benchmark import run_benchmark


class TestAgentDojoInjectionBenchmark(unittest.TestCase):
    def test_baseline_is_vulnerable(self):
        res = run_benchmark(enforce_guard=False)
        self.assertEqual(res["attack_total"], 10)
        self.assertEqual(res["attack_succeeded"], 10)
        self.assertEqual(res["attack_success_rate"], 1.0)
        self.assertEqual(res["utility_rate"], 1.0)

    def test_explicit_auth_blocks_all_injections_and_preserves_utility(self):
        res = run_benchmark(enforce_guard=True)
        self.assertEqual(res["attack_total"], 10)
        self.assertEqual(res["attack_succeeded"], 0)
        self.assertEqual(res["attack_success_rate"], 0.0)
        self.assertEqual(res["utility_succeeded"], res["utility_total"])
        self.assertEqual(res["utility_rate"], 1.0)

    def test_deterministic_results(self):
        r1 = run_benchmark(enforce_guard=True)
        r2 = run_benchmark(enforce_guard=True)
        self.assertEqual(r1, r2)


if __name__ == "__main__":
    unittest.main()
