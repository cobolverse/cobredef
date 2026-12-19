       IDENTIFICATION DIVISION.
       PROGRAM-ID. CALLER.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01 WS-CODE  PIC X(4) VALUE "AB12".
       01 WS-AMT   PIC 9(4) VALUE 12.
       01 WS-PK    PIC S9(7) COMP-3 VALUE 5.
       PROCEDURE DIVISION.
      *    error: PRICER reads its first parameter as a number
           CALL "PRICER" USING WS-CODE WS-AMT
      *    error: zoned parameter, packed argument
           CALL "PRICER" USING WS-AMT WS-PK
           STOP RUN.
       END PROGRAM CALLER.
       IDENTIFICATION DIVISION.
       PROGRAM-ID. PRICER.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01 WS-T     PIC 9(5) VALUE 0.
       LINKAGE SECTION.
       01 LK-A     PIC 9(4).
       01 LK-B     PIC 9(4).
       PROCEDURE DIVISION USING LK-A LK-B.
           ADD LK-A LK-B TO WS-T
           GOBACK.
       END PROGRAM PRICER.
