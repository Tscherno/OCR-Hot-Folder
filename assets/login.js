"use strict";
document.getElementById("login").addEventListener("submit", async event => {
  event.preventDefault();
  const form = event.target, button = form.querySelector("button"), problem = form.querySelector(".problem");
  button.disabled = true;
  problem.textContent = "";
  try {
    const answer = await fetch("/api/login", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ password: form.password.value }),
    });
    if (answer.ok) return location.replace("/" + location.hash);
    const { problems } = await answer.json();
    problem.textContent = problems.map(p => p.text).join(" ");
  } catch {
    problem.textContent = form.dataset.unreachable;
  }
  button.disabled = false;
  form.password.select();
});
