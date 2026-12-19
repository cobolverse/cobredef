       IDENTIFICATION DIVISION.
       PROGRAM-ID. SIGNS.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01 WS-A.
          05 WS-SEP  PIC S9(3) SIGN TRAILING SEPARATE VALUE -12.
          05 WS-UNS  REDEFINES WS-SEP PIC 9(4).
       01 WS-B.
          05 WS-EMB  PIC S9(4) VALUE -12.
          05 WS-PLN  REDEFINES WS-EMB PIC 9(4).
       01 WS-C.
          05 WS-ALL  PIC 9(6) VALUE 123456.
          05 WS-HALF REDEFINES WS-ALL.
             10 WS-H1 PIC 9(3).
             10 WS-H2 PIC 9(3).
       01 WS-D.
          05 WS-BIN  PIC S9(4) COMP VALUE 1.
          05 WS-BX   REDEFINES WS-BIN PIC X(2).
       01 WS-K       PIC 9(6) VALUE 0.
       PROCEDURE DIVISION.
      *    error: a separate sign byte read as a digit
           ADD WS-UNS TO WS-K
      *    warning: a negative embedded sign is not a digit
           ADD WS-PLN TO WS-K
      *    fine: halves of a number are digits
           ADD WS-H1 WS-H2 TO WS-K
      *    note (--all): text read as binary
           MOVE "AB" TO WS-BX
           ADD WS-BIN TO WS-K
           STOP RUN.
