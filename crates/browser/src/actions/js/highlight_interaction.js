
			(function() {
				const rect = __JSON_DUMPS_RECT__;
				const color = __JSON_DUMPS_COLOR__;
				const duration = __DURATION_MS__;

				// Scale corner size based on element dimensions to ensure gaps between corners
				const maxCornerSize = 20;
				const minCornerSize = 8;
				const cornerSize = Math.max(
					minCornerSize,
					Math.min(maxCornerSize, Math.min(rect.width, rect.height) * 0.35)
				);
				const borderWidth = 3;
				const startOffset = 10; // Starting offset in pixels
				const finalOffset = -3; // Final position slightly outside the element

				// Get current scroll position
				const scrollX = window.pageXOffset || document.documentElement.scrollLeft || 0;
				const scrollY = window.pageYOffset || document.documentElement.scrollTop || 0;

				// Create container for all corners
				const container = document.createElement('div');
				container.setAttribute('data-browser-use-interaction-highlight', 'true');
				container.style.cssText = `
					position: absolute;
					left: ${rect.x + scrollX}px;
					top: ${rect.y + scrollY}px;
					width: ${rect.width}px;
					height: ${rect.height}px;
					pointer-events: none;
					z-index: 2147483647;
				`;

				// Create 4 corner brackets
				const corners = [
					{ pos: 'top-left', startX: -startOffset, startY: -startOffset, finalX: finalOffset, finalY: finalOffset },
					{ pos: 'top-right', startX: startOffset, startY: -startOffset, finalX: -finalOffset, finalY: finalOffset },
					{ pos: 'bottom-left', startX: -startOffset, startY: startOffset, finalX: finalOffset, finalY: -finalOffset },
					{ pos: 'bottom-right', startX: startOffset, startY: startOffset, finalX: -finalOffset, finalY: -finalOffset }
				];

				corners.forEach(corner => {
					const bracket = document.createElement('div');
					bracket.style.cssText = `
						position: absolute;
						width: ${cornerSize}px;
						height: ${cornerSize}px;
						pointer-events: none;
						transition: all 0.15s ease-out;
					`;

					// Position corners
					if (corner.pos === 'top-left') {
						bracket.style.top = '0';
						bracket.style.left = '0';
						bracket.style.borderTop = `${borderWidth}px solid ${color}`;
						bracket.style.borderLeft = `${borderWidth}px solid ${color}`;
						bracket.style.transform = `translate(${corner.startX}px, ${corner.startY}px)`;
					} else if (corner.pos === 'top-right') {
						bracket.style.top = '0';
						bracket.style.right = '0';
						bracket.style.borderTop = `${borderWidth}px solid ${color}`;
						bracket.style.borderRight = `${borderWidth}px solid ${color}`;
						bracket.style.transform = `translate(${corner.startX}px, ${corner.startY}px)`;
					} else if (corner.pos === 'bottom-left') {
						bracket.style.bottom = '0';
						bracket.style.left = '0';
						bracket.style.borderBottom = `${borderWidth}px solid ${color}`;
						bracket.style.borderLeft = `${borderWidth}px solid ${color}`;
						bracket.style.transform = `translate(${corner.startX}px, ${corner.startY}px)`;
					} else if (corner.pos === 'bottom-right') {
						bracket.style.bottom = '0';
						bracket.style.right = '0';
						bracket.style.borderBottom = `${borderWidth}px solid ${color}`;
						bracket.style.borderRight = `${borderWidth}px solid ${color}`;
						bracket.style.transform = `translate(${corner.startX}px, ${corner.startY}px)`;
					}

					container.appendChild(bracket);

					// Animate to final position slightly outside the element
					setTimeout(() => {
						bracket.style.transform = `translate(${corner.finalX}px, ${corner.finalY}px)`;
					}, 10);
				});

				document.body.appendChild(container);

				// Auto-remove after duration
				setTimeout(() => {
					container.style.opacity = '0';
					container.style.transition = 'opacity 0.3s ease-out';
					setTimeout(() => container.remove(), 300);
				}, duration);

				return { created: true };
			})();
			