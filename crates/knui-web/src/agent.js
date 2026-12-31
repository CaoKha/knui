// Clicks an element if `text` is null, else puts it into it in place of what is there. Says why it can't, or nothing.
// It runs beside the page's scripts, which can't change what it uses.
function (text, enter) {
  if (!this.isConnected || this.ownerDocument !== document) return "gone";
  if (this.matches(":disabled, [aria-disabled=true]")) return "unfit";
  this.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
  const tell = (Kind, name, more, to = this) => to.dispatchEvent(new Kind(name, { bubbles: true, cancelable: true, composed: true, ...more }));
  const focus = () => {
    const last = document.activeElement;
    this.focus({ preventScroll: true });
    if (document.hasFocus() || last === document.activeElement) return;
    // Chromium tells a page nothing of this while it has no keyboard.
    const before = last === document.body ? null : last;
    if (before) for (const name of ["blur", "focusout"]) tell(FocusEvent, name, { bubbles: name === "focusout", relatedTarget: this }, before);
    for (const name of ["focus", "focusin"]) tell(FocusEvent, name, { bubbles: name === "focusin", relatedTarget: before });
  };
  const pick = (option, list, picked) => {
    if (!option || option.matches(":disabled") || list.matches(":disabled")) return "unfit";
    option.selected = picked;
    tell(Event, "input", {}, list);
    tell(Event, "change", {}, list);
    return "";
  };

  if (text === null) {
    const list = this instanceof HTMLOptionElement && this.closest("select");
    if (list) return pick(this, list, !list.multiple || !this.selected);
    const { x, y, width, height } = this.getBoundingClientRect();
    const mouse = { view: window, detail: 1, clientX: x + width / 2, clientY: y + height / 2 };
    const pointer = { ...mouse, pointerId: 1, pointerType: "mouse", isPrimary: true };
    // Some menus open at the press already.
    tell(PointerEvent, "pointerdown", { ...pointer, buttons: 1 });
    if (tell(MouseEvent, "mousedown", { ...mouse, buttons: 1 })) focus();
    tell(PointerEvent, "pointerup", pointer);
    tell(MouseEvent, "mouseup", mouse);
    if (this.click) this.click();
    else tell(MouseEvent, "click", mouse);
    return "";
  }

  if (this instanceof HTMLSelectElement) {
    const plain = said => said.replace(/\s+/g, " ").trim();
    return pick([...this.options].find(option => plain(option.label) === plain(text)), this, true);
  }
  const TEXTS = ["email", "number", "password", "search", "tel", "text", "url"];
  const VALUES = ["color", "date", "datetime-local", "month", "range", "time", "week"];
  const isInput = this instanceof HTMLInputElement;
  const isField = isInput || this instanceof HTMLTextAreaElement;
  const isValue = isInput && VALUES.includes(this.type);
  if (isInput ? !isValue && !TEXTS.includes(this.type) : !isField && !this.isContentEditable) return "unfit";
  if (this.readOnly) return "unfit";
  focus();
  if (isValue) {
    const before = this.value;
    this.value = text;
    // For what it can't show, a field takes nothing or a value of its own.
    const took = this.type === "color" ? this.value === text.toLowerCase() : this.type === "range" ? +this.value === +text : this.value !== "";
    if (text && !took) {
      this.value = before;
      return "unfit";
    }
    tell(Event, "input");
  } else {
    if (isField) this.select();
    else getSelection().selectAllChildren(this);
    // Unlike a new value, this tells editors what changed, and can be undone.
    if (!document.execCommand(text ? "insertText" : "delete", false, text) && text) return "unfit";
  }
  if (isField) tell(Event, "change");
  if (enter) {
    const key = { key: "Enter", code: "Enter", keyCode: 13, which: 13 };
    if (tell(KeyboardEvent, "keydown", key) && tell(KeyboardEvent, "keypress", key) && isInput && this.form) {
      // Not by the form itself, as its fields can have the names of what it can do.
      const its = [...this.getRootNode().querySelectorAll("button, input")].filter(element => element.form === this.form);
      const button = its.find(element => ["submit", "image"].includes(element.type));
      if (button) button.click();
      else if (its.filter(element => TEXTS.includes(element.type)).length === 1) HTMLFormElement.prototype.requestSubmit.call(this.form);
    }
    tell(KeyboardEvent, "keyup", key);
  }
  return "";
}
