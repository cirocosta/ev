; a log read 40 lines at a time: the state travels through reduce, and a
; finished state skips the calls that remain.
(reduce acc {"next": 1 "more": true "errors": 0 "pages": 0} i [1 2 3 4 5 6 7 8]
  (if (get acc "more")
      (let page (get (call "read_file" {"path": "app.log"
                                        "start_line": (get acc "next")
                                        "line_count": 40})
                     "data")
           lines (split (get page "content") "\n")
           {"next": (+ (get page "end_line") 1)
            "more": (< (get page "end_line") (get page "total_lines"))
            "errors": (+ (get acc "errors")
                         (len (filter line lines (contains line " ERROR "))))
            "pages": (+ (get acc "pages") 1)})
      acc))
