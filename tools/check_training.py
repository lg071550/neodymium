from gymnasium.utils.env_checker import check_env
from gymnasium.error import ResetNeeded
import numpy as np

from neodymium_env import NeodymiumEnv

def run():
    with NeodymiumEnv(duration_ms=3000, competing_makers=6, retail_agents=12,
                      feed_us=100, ack_us=15100, step_us=10000, fee_ppm=5) as env:
        check_env(env, skip_render_check=True)
        paths = []
        for _ in range(2):
            obs, info = env.reset(seed=25)
            path = []
            while not info["done"]:
                obs, reward, terminated, truncated, info = env.step([1, 5, 5, 30, 30])
                assert not terminated and truncated == info["done"]
                assert np.isfinite(obs).all() and np.isfinite(reward)
                assert abs(info["account"]["inventory"]) <= 250
                path.append((obs.tobytes(), reward, info))
            assert info["account"]["maker_lots"] > 0
            assert sum(info["summary"]["competitor_lots"]) > 0
            paths.append(path)
            try:
                env.step([0, 0, 0, 0, 0])
            except ResetNeeded:
                continue
            raise AssertionError("step after the horizon")
        assert paths[0] == paths[1]
    print("Gymnasium, deterministic observations, fills, risk and truncation passed")

if __name__ == "__main__":
    run()
