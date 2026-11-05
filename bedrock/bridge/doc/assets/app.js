(function () {
  var page = location.pathname.split("/").pop() || "index.html";

  document.querySelectorAll("[data-page]").forEach(function (link) {
    if (link.getAttribute("data-page") === page) {
      link.classList.add("active");
    }
  });

  var toggle = document.querySelector(".menu-toggle");
  var sidebar = document.querySelector(".sidebar");

  if (toggle && sidebar) {
    toggle.addEventListener("click", function () {
      sidebar.classList.toggle("open");
    });

    sidebar.addEventListener("click", function (event) {
      if (window.innerWidth <= 900 && event.target.closest("a")) {
        sidebar.classList.remove("open");
      }
    });

    document.addEventListener("click", function (event) {
      if (
        window.innerWidth <= 900 &&
        sidebar.classList.contains("open") &&
        !sidebar.contains(event.target) &&
        !toggle.contains(event.target)
      ) {
        sidebar.classList.remove("open");
      }
    });
  }

  document.querySelectorAll("pre").forEach(function (pre) {
    var button = document.createElement("button");
    button.type = "button";
    button.className = "copy-btn";
    button.textContent = "复制";
    button.addEventListener("click", function () {
      var code = pre.querySelector("code");
      var text = (code || pre).innerText;
      navigator.clipboard.writeText(text).then(
        function () {
          button.textContent = "已复制";
          setTimeout(function () {
            button.textContent = "复制";
          }, 1200);
        },
        function () {
          button.textContent = "复制失败";
          setTimeout(function () {
            button.textContent = "复制";
          }, 1200);
        }
      );
    });
    pre.appendChild(button);
  });

  var tocLinks = Array.prototype.slice.call(document.querySelectorAll(".toc a"));
  if (tocLinks.length && "IntersectionObserver" in window) {
    var byId = {};
    var targets = [];
    tocLinks.forEach(function (link) {
      var id = link.getAttribute("href").slice(1);
      var target = document.getElementById(id);
      if (target) {
        byId[id] = link;
        targets.push(target);
      }
    });

    var observer = new IntersectionObserver(
      function (entries) {
        entries.forEach(function (entry) {
          if (!entry.isIntersecting) {
            return;
          }
          tocLinks.forEach(function (link) {
            link.classList.remove("active");
          });
          var active = byId[entry.target.id];
          if (active) {
            active.classList.add("active");
          }
        });
      },
      { rootMargin: "-80px 0px -70% 0px", threshold: 0 }
    );

    targets.forEach(function (target) {
      observer.observe(target);
    });
  }
})();
