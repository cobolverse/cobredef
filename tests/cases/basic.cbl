       IDENTIFICATION DIVISION.
       PROGRAM-ID. BASIC.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01 WS-GRP.
          05 WS-NUM PIC 9(4) VALUE 12.
          05 WS-TXT REDEFINES WS-NUM PIC X(4).
       01 WS-PK.
          05 WS-P   PIC S9(5) COMP-3 VALUE 1.
          05 WS-PX  REDEFINES WS-P PIC X(3).
       01 WS-DATE.
          05 WS-YMD PIC 9(8) VALUE 20261219.
          05 WS-PARTS REDEFINES WS-YMD.
             10 WS-Y PIC 9(4).
             10 WS-M PIC 9(2).
             10 WS-D PIC 9(2).
       01 WS-IN  PIC X(4).
       01 WS-K   PIC 9(4).
       PROCEDURE DIVISION.
       MAIN-PARA.
      *    fine: the date split reads digits written as digits
           ADD WS-M TO WS-K
      *    error: text over a number
           MOVE "AB" TO WS-TXT
           ADD 1 TO WS-NUM
      *    fine: digits in a text literal
           MOVE "0042" TO WS-TXT
           ADD 1 TO WS-NUM
      *    warning: unknown text, then guarded
           ACCEPT WS-IN
           MOVE WS-IN TO WS-TXT
           DISPLAY WS-NUM
           IF WS-NUM IS NUMERIC
              ADD 1 TO WS-NUM
           END-IF
      *    error: zoned digits read as packed
           MOVE "123" TO WS-PX
           ADD WS-P TO WS-K
           PERFORM FIX-IT
           ADD WS-P TO WS-K
           STOP RUN.
       FIX-IT.
           MOVE 7 TO WS-P.
