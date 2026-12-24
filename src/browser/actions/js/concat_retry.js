
									function(newValue) {
										if (this.value !== undefined) {
											// Pick the descriptor for THIS element type; calling the
											// HTMLInputElement setter on a textarea or web component
											// throws Illegal invocation.
											var desc = null;
											if (this instanceof HTMLInputElement) {
												desc = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
											} else if (this instanceof HTMLTextAreaElement) {
												desc = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value');
											}
											if (desc && desc.set) {
												try {
													desc.set.call(this, newValue);
												} catch (e) {
													this.value = newValue;
												}
											} else {
												this.value = newValue;
											}
										} else if (this.isContentEditable) {
											this.textContent = newValue;
										}
										this.dispatchEvent(new Event('input', { bubbles: true }));
										this.dispatchEvent(new Event('change', { bubbles: true }));
										return this.value !== undefined ? this.value : this.textContent;
									}
								