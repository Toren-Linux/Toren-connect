// The part after the # stays in the browser. This page only hands it to the app.
const show = (id) => { document.getElementById(id).hidden = false; };
const code = location.hash.slice(1);
const name = (new URLSearchParams(code.replace(/\+/g, "%2B")).get("n") || "").slice(0, 32);
const valid = /^v=1&i=[\w-]{32,38}&n=[\w%-]+&k=[\w-]{43}&s=[\w-]{22}&a=[\d.,]*(&b=[0-9A-F]{0,12})?$/.test(code);

const iphone = /iPhone|iPad/.test(navigator.userAgent);
if (iphone) {
  document.getElementById("android").hidden = true;
  show("ios");
  show("iphone");
}
if (valid && name) {
  document.getElementById("title").textContent = `Connect to ${name}`;
  document.getElementById("text").textContent = "Tap Connect to open the app.";
  document.getElementById("open").href = `torenconnect://pair#${code}`;
  show("open");
  if (!iphone) show("after");
}
