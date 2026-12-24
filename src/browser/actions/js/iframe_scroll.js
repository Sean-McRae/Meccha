
								function() {
									try {
										const doc = this.contentDocument || this.contentWindow.document;
										if (doc) {
											const scrollElement = doc.documentElement || doc.body;
											if (scrollElement) {
												const oldScrollTop = scrollElement.scrollTop;
												scrollElement.scrollTop += __PIXELS__;
												const newScrollTop = scrollElement.scrollTop;
												return {
													success: true,
													oldScrollTop: oldScrollTop,
													newScrollTop: newScrollTop,
													scrolled: newScrollTop - oldScrollTop
												};
											}
										}
										return {success: false, error: 'Could not access iframe content'};
									} catch (e) {
										return {success: false, error: e.toString()};
									}
								}
							