document.querySelectorAll('video[data-default-volume]').forEach(video => {
  // Set once; leave later volume changes to the viewer. The audio is also mixed quietly.
  video.volume = Number(video.dataset.defaultVolume);
});
