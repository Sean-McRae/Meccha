
							(() => {
								const walker = document.createTreeWalker(
									document.body,
									NodeFilter.SHOW_TEXT,
									null,
									false
								);
								let node;
								while (node = walker.nextNode()) {
									if (node.textContent.includes("__EVENT_TEXT__")) {
										node.parentElement.scrollIntoView({behavior: 'smooth', block: 'center'});
										return true;
									}
								}
								return false;
							})()
						