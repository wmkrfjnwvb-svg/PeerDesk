#include "../native/rtc_repair_budget.h"

#include <cassert>
#include <cstdint>

int main() {
  peerdesk::RepairBudget budget;
  // 768 kbit/s * 100 ms / 8 * 32/256 = 1200 B.
  auto step = [&](int64_t at, uint8_t q8, bool expected) {
    budget.Observe(at, 768000, 100, q8, 1200);
    assert(budget.enabled() == expected);
  };
  step(0, 32, false);
  step(99, 32, false);
  step(100, 31, false);
  step(110, 32, false);
  step(210, 32, true);
  step(300, 15, true);
  step(500, 16, true);
  step(510, 0, true);
  step(709, 0, true);
  step(710, 0, false);
  step(800, 64, false);
  budget.Observe(850, 0, 100, 64, 1200);
  step(900, 64, false);
  budget.Observe(910, 768000, 0, 64, 1200);
  step(1000, 64, false);
  budget.Observe(1010, 768000, 100, 64, 0);
  step(1100, 64, false);
  step(5, 64, false);
  step(105, 64, true);
}
