// The mailroom's checklist: keeps the ticked steps in this browser and counts them. What a tick does
// to the room is all in site.css.
const KEY = "office-mailroom";
const steps = [...document.querySelectorAll(".checklist input")];
const count = document.getElementById("count");
const room = document.querySelector(".room");
const bars = document.querySelectorAll(".bar i");

function showCount() {
  const done = steps.filter((step) => step.checked).length;
  count.textContent = `${done} of ${steps.length} done`;
  bars.forEach((bar, i) => bar.classList.toggle("on", i < done));
  room.ariaLabel = done === steps.length ? "The mailroom, all lit up" : "The mailroom";
}

const ticked = JSON.parse(localStorage.getItem(KEY) ?? "[]");
for (const step of steps) step.checked = ticked.includes(step.id);
showCount();

document.querySelector(".checklist").addEventListener("change", () => {
  // Parts move only from the first tick on: a room opened with steps already ticked starts at rest.
  document.body.classList.add("moving");
  localStorage.setItem(KEY, JSON.stringify(steps.filter((step) => step.checked).map((step) => step.id)));
  showCount();
});
