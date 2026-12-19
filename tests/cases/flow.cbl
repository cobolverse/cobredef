       IDENTIFICATION DIVISION.
       PROGRAM-ID. FLOW.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01 WS-AMT.
          05 WS-N   PIC S9(5)V99.
          05 WS-X   REDEFINES WS-N PIC X(7).
       01 WS-K      PIC 9(4) VALUE 0.
       PROCEDURE DIVISION.
       MAIN-PARA.
           PERFORM LOAD-TEXT
      *    error: LOAD-TEXT always leaves text in WS-N
           ADD WS-N TO WS-K
           PERFORM CLEAN THRU CLEAN-EXIT
      *    fine: CLEAN THRU CLEAN-EXIT always moves a number in
           ADD WS-N TO WS-K
           IF WS-K > 5
              GO TO SKIP-IT
           END-IF
           MOVE SPACES TO WS-X.
       SKIP-IT.
      *    warning: spaces on one path only
           DISPLAY WS-N
           STOP RUN.
       LOAD-TEXT.
           MOVE "ABCDEFG" TO WS-X.
       CLEAN.
           IF WS-K = 0
              GO TO CLEAN-ZERO
           END-IF
           MOVE 1 TO WS-N
           GO TO CLEAN-EXIT.
       CLEAN-ZERO.
           MOVE 0 TO WS-N.
       CLEAN-EXIT.
           EXIT.
