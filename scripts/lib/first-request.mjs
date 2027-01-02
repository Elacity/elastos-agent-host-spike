// The test answers the first request to an address, and every later one goes its own way.
// The route itself stays. Playwright's `times: 1` takes the last route away at once, and with it the
// browser's watch over requests: one that the page sends in that moment is never answered.
export async function firstRequest(target, address, answer) {
  let first = true;
  await target.route(address, (route) => {
    if (!first) return route.fallback();
    first = false;
    return answer(route);
  });
}
