#include "../native/rtc_repair_budget.h"

#include <cassert>
#include <cstdint>
#include <vector>

int main() {
  using peerdesk::RepairBudget;
  RepairBudget budget;
  auto step = [&](int64_t at, size_t count, size_t lost, bool expected,
                  uint32_t rate = 576000) {
    std::vector<bool> mask(lost, true);
    mask.resize(count);
    budget.Observe(at, rate, 100, mask, 1200);
    assert(budget.enabled() == expected);
  };

  step(0, 39, 3, false);
  step(1000, 1, 0, true);
  step(2000, 0, 0, true, 432000);
  step(2001, 0, 0, false, 431999);
  step(2002, 0, 0, false);
  step(2100, 1, 0, true);
  step(3000, 0, 0, false);
  assert(budget.reports() == 2 && budget.missing() == 0);

  // One normal update can contain a full second of feedback.
  step(4000, 95, 9, true);
  step(5000, 0, 0, true);
  step(6000, 0, 0, true);
  step(7000, 100, 10, false);
  assert(budget.reports() == 0);
  step(7100, 100, 10, true);
  step(7200, 0, 0, false, 0);
  step(7300, 127, 6, false);
  step(7400, 1, 1, true);
  assert(budget.reports() == 128 && budget.missing() == 7);
  step(7500, 1, 0, true);
  assert(budget.reports() == 128 && budget.missing() == 6);
  step(7600, 3, 0, true);
  assert(budget.missing() == 3);
  step(7700, 1, 0, false);
  assert(budget.missing() == 2);

  // Only the last 128 reports count even when one batch is much larger.
  step(7800, 256, 128, false);
  assert(budget.reports() == 128 && budget.missing() == 0);
  step(7900, 129, 8, true);
  assert(budget.reports() == 128 && budget.missing() == 7);
  step(20, 40, 3, false);
  assert(budget.reports() == 0);
  step(30, 40, 2, false);
  step(40, 40, 2, true);
  budget.Observe(50, 1000000, 0, {true}, 1200);
  assert(budget.reports() == 0 && !budget.enabled());
  budget.Observe(60, 1000000, 100, {true}, 0);
  assert(budget.reports() == 0 && !budget.enabled());

  // Only the first usable RTT may activate protection from an earlier batch.
  std::vector<bool> loss(60);
  loss[0] = loss[1] = loss[2] = true;
  RepairBudget warm;
  warm.Observe(0, 576000, 0, loss, 1200);
  assert(!warm.enabled() && warm.waiting_for_rtt());
  assert(warm.reports() == 60 && warm.missing() == 3);
  warm.Observe(1000, 576000, 100, {}, 1200);
  assert(warm.enabled() && !warm.waiting_for_rtt());
  warm.Observe(1010, 576000, 0, loss, 1200);
  warm.Observe(1011, 576000, 0, loss, 1200);
  warm.Observe(1012, 576000, 100, {}, 1200);
  assert(!warm.enabled() && !warm.reports());

  RepairBudget weak;
  weak.Observe(0, 576000, 0, loss, 1200);
  weak.Observe(100, 575999, 100, {}, 1200);
  weak.Observe(200, 576000, 100, {}, 1200);
  assert(!weak.enabled());
  weak.Observe(250, 576000, 100, {true}, 1200);
  assert(weak.enabled());

  RepairBudget stale;
  stale.Observe(0, 576000, 0, loss, 1200);
  stale.Observe(3000, 576000, 100, loss, 1200);
  assert(!stale.enabled() && !stale.reports());

  RepairBudget reset;
  reset.Observe(500, 576000, 0, loss, 1200);
  reset.Observe(501, 0, 0, loss, 1200);
  assert(!reset.reports());
  reset.Observe(600, 576000, 0, loss, 1200);
  reset.Observe(599, 576000, 100, {}, 1200);
  assert(!reset.enabled() && !reset.reports());
}
