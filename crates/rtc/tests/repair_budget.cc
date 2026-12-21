#include "../native/rtc_repair_budget.h"

#include <cassert>
#include <cstdint>
#include <vector>

int main() {
  using peerdesk::RepairBudget;
  RepairBudget budget;
  auto step = [&](int64_t at, size_t reports, size_t missing, bool expected,
                  uint32_t rate = 576000) {
    std::vector<bool> mask(missing, true);
    mask.resize(reports);
    budget.Observe(at, rate, 100, mask, 1200);
    assert(budget.enabled() == expected);
  };

  // Many reports on one tick are still one batch. Empty samples cannot
  // open the gate. The first qualifying batch must persist for one RTT.
  step(0, 20, 2, false);
  step(0, 20, 2, false);
  step(100, 0, 0, false);
  step(200, 10, 0, false);
  step(299, 5, 0, false);
  step(300, 5, 0, true);
  assert(budget.reports() == 60 && budget.missing() == 4);
  step(400, 0, 0, true, 432000);
  step(450, 1, 0, false, 431999);
  step(550, 10, 2, false, 575999);
  step(600, 10, 2, false);
  step(700, 10, 2, true);
  step(701, 0, 0, false, 0);
  assert(budget.reports() == 0 && budget.missing() == 0);

  // A single missing feedback event on a quiet screen cannot activate FEC.
  step(800, 1, 1, false);
  step(950, 1, 0, false);
  step(1000, 38, 2, false);
  step(1100, 20, 0, true);
  step(1200, 90, 0, true);
  step(1399, 10, 0, true);
  step(1400, 10, 0, false);
  step(2400, 100, 50, false);
  assert(budget.reports() == 0);
  step(2500, 20, 4, false);
  step(2600, 20, 4, false);
  step(2700, 20, 4, true);
  step(3700, 0, 0, false);
  step(3800, 20, 5, false);
  step(3900, 20, 5, false);
  step(4000, 20, 5, true);
  step(4200, 1, 0, true);
  step(4800, 1, 0, true);
  step(5000, 1, 0, false);  // Trickle without a full second of silence.
  assert(budget.reports() == 3);
  step(5100, 20, 5, false);
  step(5200, 20, 5, false);
  step(5300, 20, 5, true);
  step(3000, 20, 5, false);
  assert(budget.reports() == 0);
  budget.Observe(4000, 1000000, 0, {true}, 1200);
  budget.Observe(4001, 1000000, 100, {true}, 0);
  assert(budget.reports() == 0 && !budget.enabled());
}
