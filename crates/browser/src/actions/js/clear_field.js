
						function() {
							// Check if it's a contenteditable element
							const hasContentEditable = this.getAttribute('contenteditable') === 'true' ||
													this.getAttribute('contenteditable') === '' ||
													this.isContentEditable === true;

							if (hasContentEditable) {
								// For contenteditable elements, clear all content
								while (this.firstChild) {
									this.removeChild(this.firstChild);
								}
								this.textContent = "";
								this.innerHTML = "";

								// Focus and position cursor at the beginning
								this.focus();
								const selection = window.getSelection();
								const range = document.createRange();
								range.setStart(this, 0);
								range.setEnd(this, 0);
								selection.removeAllRanges();
								selection.addRange(range);

								// Dispatch events
								this.dispatchEvent(new Event("input", { bubbles: true }));
								this.dispatchEvent(new Event("change", { bubbles: true }));

								return {cleared: true, method: 'contenteditable', finalText: this.textContent};
							} else if (this.value !== undefined) {
								// For regular inputs with value property
								try {
									this.select();
								} catch (e) {
									// ignore
								}
								// For real <input>/<textarea>, use the prototype's native value setter:
								// React patches the instance setter to track values, so a direct
								// `this.value = ""` makes React's tracker think nothing changed and the
								// input event gets ignored, leaving controlled components with the old
								// value. For anything else with a .value accessor (web components,
								// selects), the prototype setter throws Illegal invocation - keep using
								// the element's own setter there.
								if (this instanceof HTMLInputElement || this instanceof HTMLTextAreaElement) {
									const proto = this instanceof HTMLTextAreaElement
										? window.HTMLTextAreaElement.prototype
										: window.HTMLInputElement.prototype;
									const desc = Object.getOwnPropertyDescriptor(proto, 'value');
									try {
										desc.set.call(this, "");
									} catch (e) {
										this.value = "";
									}
								} else {
									this.value = "";
								}
								this.dispatchEvent(new Event("input", { bubbles: true }));
								this.dispatchEvent(new Event("change", { bubbles: true }));
								return {cleared: true, method: 'value', finalText: this.value};
							} else {
								return {cleared: false, method: 'none', error: 'Not a supported input type'};
							}
						}
					