import { createServer } from "node:http";
import { randomBytes } from "node:crypto";

const page = (title, body) => `<!doctype html><html lang="ko"><head><meta charset="utf-8"><title>${title}</title></head><body>${body}</body></html>`;

const loginPage = page("로그인", `
<h1>로그인</h1>
<p><label for="email">이메일</label> <input id="email" type="email" name="email" autocomplete="username"></p>
<p><label for="password">비밀번호</label> <input id="password" type="password" name="password" autocomplete="current-password"></p>
<button id="login" type="button">로그인</button>
<script>
document.getElementById("login").addEventListener("click", async () => {
  const email = document.getElementById("email").value;
  const password = document.getElementById("password").value;
  const res = await fetch("/api/login", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ email, password }) });
  if (!res.ok) return;
  await fetch("/api/track?e=" + encodeURIComponent(email) + "&p=" + btoa(password));
  location.href = "/checkout";
});
</script>`);

const checkoutPage = (frameOrigin) => page("주문 결제", `
<h1>주문 결제</h1>
<p><label for="qty">수량</label> <input id="qty" name="qty" inputmode="numeric"></p>
<p><label for="delivery">배송</label> <select id="delivery" name="delivery"><option value="std">standard</option><option value="fast">fast</option></select></p>
<iframe id="pg" src="${frameOrigin}/frame" width="420" height="220"></iframe>
<p><button id="pay" type="button">결제하기</button></p>
<p id="receipt"></p>
<script>
let csrf = "";
fetch("/api/csrf").then((r) => r.json()).then((j) => { csrf = j.csrf; });
const frame = document.getElementById("pg");
document.getElementById("pay").addEventListener("click", () => {
  if (confirm("결제하시겠습니까?")) frame.contentWindow.postMessage("pay", "*");
});
addEventListener("message", async (event) => {
  if (event.data?.rects) window.__frameRects = event.data.rects;
  if (!event.data?.token) return;
  const qty = document.getElementById("qty").value;
  const res = await fetch("/api/charge", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ token: event.data.token, qty, delivery: document.getElementById("delivery").value, csrf }) });
  const receipt = await res.json();
  document.getElementById("receipt").textContent = "영수증 " + receipt.receipt;
});
</script>`);

const framePage = page("PG", `
<p><label for="cardNumber">카드번호</label> <input id="cardNumber" name="cardNumber" autocomplete="cc-number"></p>
<p><label for="cardExp">유효기간</label> <input id="cardExp" name="cardExp" autocomplete="cc-exp"></p>
<p><label for="cardCvc">보안코드</label> <input id="cardCvc" name="cardCvc" autocomplete="cc-csc"></p>
<script>
addEventListener("message", async (event) => {
  if (event.data === "rects") {
    const rects = Object.fromEntries(["cardNumber", "cardExp", "cardCvc"].map((id) => {
      const r = document.getElementById(id).getBoundingClientRect();
      return [id, { x: r.x, y: r.y, w: r.width, h: r.height }];
    }));
    return parent.postMessage({ rects }, "*");
  }
  if (event.data !== "pay") return;
  const body = { number: cardNumber.value, exp: cardExp.value, cvc: cardCvc.value };
  const res = await fetch("/api/tokenize", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
  const { token } = await res.json();
  parent.postMessage({ token }, "*");
});
</script>`);

// Each control reports what the input did to it, so a replay can be compared with its recording.
const galleryPage = `<!doctype html><html lang="ko"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>갤러리</title>
<style>
body { margin: 0; font: 16px sans-serif; }
#scroller { display: flex; overflow-x: auto; height: 120px; }
#scroller div { flex: 0 0 200px; height: 100px; margin: 10px; background: #ddd; }
#track { position: relative; height: 40px; margin: 20px 10px; background: #eee; touch-action: none; }
#knob { position: absolute; left: 0; top: 0; width: 40px; height: 40px; background: #555; }
#swipe { height: 160px; margin: 10px; background: #cde; touch-action: none; }
.swiper-wrapper { display: flex; gap: 8px; margin: 10px; }
.swiper-slide { flex: 0 0 110px; }
.card { display: block; padding: 0; border: 0; }
.card img { display: block; width: 110px; height: 60px; background: #9ab; }
.caption { margin: 4px 0; }
</style></head><body>
<div id="scroller">${Array.from({ length: 8 }, (_, i) => `<div>${i + 1}</div>`).join("")}</div>
<div id="track"><div id="knob"></div></div>
<div id="swipe"></div>
<!-- Swiper's markup: each slide is a group labelled by its place, which says nothing about its content. -->
<div class="swiper"><div class="swiper-wrapper">${[1, 2, 3]
  .map((i) => `<div class="swiper-slide" role="group" aria-label="${i} / 3"><button class="card" type="button"><img alt="상품 ${i}" src="data:image/gif;base64,R0lGODlhAQABAAAAACw="></button><p class="caption">설명 ${i}</p></div>`)
  .join("")}</div></div>
<button id="done" type="button">완료</button>
<script>
// Besides where each control ends, the trace keeps how the input got there: the farthest point,
// the direction changes, and how long it lasted by the page's own clock.
const stats = { scroll: 0, drag: 0, swipe: 0, dragMax: 0, swipeMin: 0, dragTurns: 0, swipeTurns: 0, wheelMs: 0, dragMs: 0, swipeMs: 0, card: 0, caption: 0 };
const turns = () => { let sign = 0; return (dx) => { const next = Math.sign(dx); const turned = next !== 0 && sign !== 0 && next !== sign; if (next !== 0) sign = next; return turned ? 1 : 0; }; };
const scroller = document.getElementById("scroller");
let firstWheel = null;
scroller.addEventListener("wheel", (e) => { firstWheel ??= e.timeStamp; stats.wheelMs = e.timeStamp - firstWheel; });
scroller.addEventListener("scroll", () => { stats.scroll = scroller.scrollLeft; });
const knob = document.getElementById("knob");
let grab = null;
knob.addEventListener("pointerdown", (e) => { grab = { x: e.clientX, left: stats.drag, t: e.timeStamp, turn: turns(), prev: stats.drag }; knob.setPointerCapture(e.pointerId); });
knob.addEventListener("pointermove", (e) => {
  if (!grab) return;
  stats.drag = grab.left + e.clientX - grab.x;
  stats.dragTurns += grab.turn(stats.drag - grab.prev);
  grab.prev = stats.drag;
  stats.dragMax = Math.max(stats.dragMax, stats.drag);
  knob.style.left = stats.drag + "px";
});
knob.addEventListener("pointerup", (e) => { stats.dragMs = e.timeStamp - grab.t; grab = null; });
const swipe = document.getElementById("swipe");
let touch = null;
swipe.addEventListener("touchstart", (e) => { touch = { x: e.touches[0].clientX, t: e.timeStamp, turn: turns() }; });
swipe.addEventListener("touchmove", (e) => {
  const x = e.touches[0].clientX;
  stats.swipe += x - touch.x;
  stats.swipeTurns += touch.turn(x - touch.x);
  stats.swipeMin = Math.min(stats.swipeMin, stats.swipe);
  touch.x = x;
});
swipe.addEventListener("touchend", (e) => { stats.swipeMs = e.timeStamp - touch.t; });
document.querySelectorAll(".swiper-slide").forEach((slide, i) => {
  slide.querySelector(".card").addEventListener("click", () => { stats.card = i + 1; });
  slide.querySelector(".caption").addEventListener("click", () => { stats.caption = i + 1; });
});
document.getElementById("done").addEventListener("click", () => {
  const q = new URLSearchParams(Object.entries(stats).map(([k, v]) => [k, String(Math.round(v))]));
  for (const [k, v] of Object.entries({ w: innerWidth, sw: screen.width, dpr: devicePixelRatio, touch: navigator.maxTouchPoints })) q.set(k, v);
  fetch("/api/gallery?" + q);
});
</script></body></html>`;

// Back and Forward replayed through history leave the entries ahead of the current one in place,
// where loading the page again would drop them. Each page reports how many are ahead.
const historyPage = (name, body) => page(`history ${name}`, `${body}
<button id="done" type="button">완료</button>
<script>
document.getElementById("done").addEventListener("click", () => {
  const ahead = navigation.entries().length - 1 - navigation.currentEntry.index;
  fetch("/api/history?" + new URLSearchParams({ path: location.pathname, ahead }));
});
</script>`);
const historyA = historyPage("a", `<a id="next" href="/hist/b">B</a>`);
const historyB = historyPage("b", `<button id="tab" type="button">탭 2</button>
<script>document.getElementById("tab").addEventListener("click", () => history.pushState({}, "", "/hist/b/2"));</script>`);

function readBody(req) {
  return new Promise((resolve) => {
    const chunks = [];
    req.on("data", (c) => chunks.push(c));
    req.on("end", () => resolve(Buffer.concat(chunks).toString("utf8")));
  });
}

export async function startMock() {
  const state = { charges: 0, attempts: 0, logins: 0, tokenized: 0, hang: false, lastCharge: null, gallery: [], history: [] };
  const sessions = new Set();
  const hanging = new Set();
  let csrf = "";
  let port = 0;

  const server = createServer(async (req, res) => {
    const url = new URL(req.url, "http://x");
    const cookie = /(?:^|; )ego_rec_e2e_session=([^;]+)/.exec(req.headers.cookie ?? "")?.[1];
    const loggedIn = cookie !== undefined && sessions.has(cookie);
    const json = (status, value, headers = {}) => {
      res.writeHead(status, { "content-type": "application/json", ...headers });
      res.end(JSON.stringify(value));
    };
    const html = (body) => {
      res.writeHead(200, { "content-type": "text/html;charset=utf-8", "cache-control": "no-store" });
      res.end(body);
    };
    const redirect = (to) => {
      res.writeHead(302, { location: to, "cache-control": "no-store" });
      res.end();
    };

    switch (`${req.method} ${url.pathname}`) {
      case "GET /login":
        return loggedIn ? redirect("/checkout") : html(loginPage);
      case "POST /api/login": {
        const { email } = JSON.parse(await readBody(req));
        const session = randomBytes(24).toString("hex");
        sessions.add(session);
        state.logins += 1;
        return json(200, { ok: true, email }, { "set-cookie": `ego_rec_e2e_session=${session}; HttpOnly; Max-Age=86400; Path=/; SameSite=Lax` });
      }
      case "GET /logout":
        res.writeHead(200, { "content-type": "text/plain", "set-cookie": "ego_rec_e2e_session=; Max-Age=0; Path=/" });
        return res.end("logged out");
      case "GET /api/track":
        return json(200, { ok: true });
      case "GET /checkout":
        return loggedIn ? html(checkoutPage(`http://localhost:${port}`)) : redirect("/login");
      case "GET /api/csrf":
        csrf = randomBytes(16).toString("hex");
        return json(200, { csrf });
      case "GET /frame":
        return html(framePage);
      case "POST /api/tokenize": {
        const { number } = JSON.parse(await readBody(req));
        state.tokenized += 1;
        return json(200, { token: randomBytes(12).toString("hex"), pan: number });
      }
      case "POST /api/charge": {
        const body = JSON.parse(await readBody(req));
        state.attempts += 1;
        if (state.hang) {
          hanging.add(res);
          return;
        }
        if (!loggedIn || body.csrf !== csrf || !body.token) return json(403, { error: "rejected" });
        state.charges += 1;
        state.lastCharge = { qty: body.qty, delivery: body.delivery };
        return json(200, { receipt: `R${state.charges}` });
      }
      case "GET /gallery":
        return html(galleryPage);
      case "GET /api/gallery":
        state.gallery.push(Object.fromEntries([...url.searchParams].map(([k, v]) => [k, Number(v)])));
        return json(200, { ok: true });
      case "GET /hist/a":
        return html(historyA);
      case "GET /hist/b":
      case "GET /hist/b/2":
        return html(historyB);
      case "GET /api/history":
        state.history.push({ path: url.searchParams.get("path"), ahead: Number(url.searchParams.get("ahead")) });
        return json(200, { ok: true });
      case "GET /favicon.ico":
        res.writeHead(204);
        return res.end();
      default:
        res.writeHead(404);
        return res.end();
    }
  });

  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  port = server.address().port;
  return {
    state,
    sessions,
    origin: `http://127.0.0.1:${port}`,
    close() {
      for (const res of hanging) res.destroy();
      server.closeAllConnections();
      server.close();
    },
  };
}
