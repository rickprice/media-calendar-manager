// The app's only script of its own: a browser has no other way to make or use a passkey.
// It hands the options a form carries to the browser, and posts the answer with that form.
for (const form of document.querySelectorAll("form[data-passkey]")) {
  const making = form.dataset.passkey === "create";
  const parse = making ? "parseCreationOptionsFromJSON" : "parseRequestOptionsFromJSON";
  // Too old a browser, or not HTTPS: the form stays hidden.
  if (!window.PublicKeyCredential?.[parse]) continue;
  form.hidden = false;
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const failed = form.querySelector("[role=alert]");
    failed.hidden = true;
    try {
      const publicKey = PublicKeyCredential[parse](JSON.parse(form.dataset.options));
      const credential = await navigator.credentials[making ? "create" : "get"]({ publicKey });
      form.elements.credential.value = JSON.stringify(credential);
      form.submit();
    } catch {
      failed.hidden = false;
    }
  });
}
